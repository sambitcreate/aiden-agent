//! port-of: main/services/form-fill/eval-fixtures.test.ts
//!
//! Slice E evaluation fixtures. Each case pairs a bounded `Label: value`
//! document with a synthetic exact-window element snapshot and a scripted
//! argmax score so the full extract → render → score → plan pipeline can be
//! measured without the native scorer (which runs only on macOS). The fixtures
//! are inline in the TypeScript test and are copied here verbatim.

use regex::Regex;

use aiden_computer_use::form_fill::extract::{
    ExtractInput, FormFillEntity, FormFillExtraction, FormFillExtractionError, FormFillExtractionFailure,
    extract_form_fill_entities,
};
use aiden_computer_use::form_fill::planner::{
    FORM_FILL_FIXED_ACTIONS, FormFillAction, FormFillElement, FormFillElementScore, FormFillPlan, FormFillPlanOutcome,
    FormFillPlannerThresholds, plan_form_fill,
};

fn fixed_action_index(action: FormFillAction) -> usize {
    FORM_FILL_FIXED_ACTIONS.iter().position(|a| *a == action).unwrap()
}

fn score_with(
    element_index: usize,
    selected_index: usize,
    entity_count: usize,
    top_probability: f64,
    second_probability: f64,
) -> FormFillElementScore {
    let option_count = entity_count + FORM_FILL_FIXED_ACTIONS.len();
    let rest = (1.0 - top_probability - second_probability) / (option_count - 2) as f64;
    let probabilities = (0..option_count)
        .map(|index| {
            if index == selected_index {
                top_probability
            } else if index == (selected_index + 1) % option_count {
                second_probability
            } else {
                rest
            }
        })
        .collect();
    FormFillElementScore {
        element_index,
        selected_index: selected_index as i64,
        probabilities,
        context_was_truncated: false,
        truncated_option_indices: Vec::new(),
    }
}

fn score(element_index: usize, selected_index: usize, entity_count: usize) -> FormFillElementScore {
    score_with(element_index, selected_index, entity_count, 0.92, 0.02)
}

/// Scripted argmax on the fixed `skip` action (last option index).
fn skip_score(element_index: usize, entity_count: usize) -> FormFillElementScore {
    score(element_index, entity_count + fixed_action_index(FormFillAction::Skip), entity_count)
}

const REGISTRATION_DOC: &str =
    "First name: Ada\nLast name: Lovelace\nEmail: ada@example.com\nStreet address: 12 Analytical Way";

fn extract(attachment_id: &str, text: &str, name: &str) -> Result<FormFillExtraction, FormFillExtractionError> {
    extract_form_fill_entities(ExtractInput {
        attachment_id,
        text: Some(text),
        size: text.encode_utf16().count(),
        name,
    })
}

fn el(index: usize, role: &str, label: &str) -> FormFillElement {
    FormFillElement { index, role: Some(role.to_owned()), label: Some(label.to_owned()), ..FormFillElement::default() }
}

fn text_field(index: usize, label: &str, value: &str) -> FormFillElement {
    FormFillElement { value: Some(value.to_owned()), ..el(index, "textfield", label) }
}

fn with_actions(element: FormFillElement, actions: &[&str]) -> FormFillElement {
    FormFillElement { actions: Some(actions.iter().map(|a| (*a).to_owned()).collect()), ..element }
}

fn checkbox(index: usize, label: &str, checked: Option<bool>) -> FormFillElement {
    with_actions(FormFillElement { checked, ..el(index, "checkbox", label) }, &["press"])
}

fn plan(
    entities: &[FormFillEntity],
    elements: &[FormFillElement],
    form_title: &str,
    scores: &[FormFillElementScore],
) -> FormFillPlan {
    plan_form_fill(entities, elements, form_title, scores, FormFillPlannerThresholds::default())
}

fn matches(pattern: &str, text: &str) -> bool {
    Regex::new(pattern).unwrap().is_match(text)
}

/// ts: fixture 1 — registration form: fields fill, synonyms match, submit is excluded
#[test]
fn fixture_1_registration_form_fields_fill_synonyms_match_submit_is_excluded() {
    let extraction = extract("att-1", REGISTRATION_DOC, "registration.txt").unwrap();
    assert_eq!(extraction.entities.len(), 4);
    let elements = vec![
        text_field(0, "First name", ""),
        text_field(1, "Last name", ""),
        text_field(2, "Email", ""),
        // Synonym: the document says "Street address", the field says "Address line 1".
        text_field(3, "Address line 1", ""),
        with_actions(el(4, "button", "Submit"), &["press"]),
        el(5, "static", "Patient registration"),
    ];
    let n = extraction.entities.len();
    let plan = plan(
        &extraction.entities,
        &elements,
        "Patient registration",
        &[
            score(0, 0, n), // First name entity
            score(1, 1, n),
            score(2, 2, n),
            score(3, 3, n), // model maps the synonym field to the street entity
            skip_score(4, n),
        ],
    );
    assert_eq!(plan.fills.len(), 4);
    assert_eq!(
        plan.fills.iter().map(|row| (row.element_index, row.value.clone())).collect::<Vec<_>>(),
        vec![
            (0, Some("Ada".to_owned())),
            (1, Some("Lovelace".to_owned())),
            (2, Some("ada@example.com".to_owned())),
            (3, Some("12 Analytical Way".to_owned())),
        ]
    );
    // Every fill carries document provenance.
    for row in &plan.fills {
        assert!(row.source.as_ref().is_some_and(|source| source.line >= 1));
        assert_eq!(row.value.as_deref(), Some(extraction.entities[row.entity_index.unwrap()].value.as_str()));
    }
    let submit = plan.rows.iter().find(|row| row.element_index == 4).unwrap();
    assert_eq!(submit.outcome, FormFillPlanOutcome::Skip);
    assert_eq!(submit.action, FormFillAction::Skip);
    assert!(matches("never part of the fill batch", submit.reason.as_deref().unwrap_or("")));
    // Non-control elements produce no row at all.
    assert!(!plan.rows.iter().any(|row| row.element_index == 5));
    assert!(!plan.has_review);
}

/// ts: fixture 2 — distractor entities are never written; already-filled fields are skipped
#[test]
fn fixture_2_distractor_entities_are_never_written_already_filled_fields_are_skipped() {
    let doc = "Phone: +1 555 0100\nBlood type: O-\nMiddle name: Grace";
    let extraction = extract("att-2", doc, "contact.txt").unwrap();
    assert_eq!(extraction.entities.len(), 3);
    let elements = vec![text_field(0, "Phone", "+1 555 0100"), text_field(1, "Notes", "")];
    let n = extraction.entities.len();
    let plan = plan(&extraction.entities, &elements, "Contact", &[score(0, 0, n), skip_score(1, n)]);
    assert_eq!(plan.fills.len(), 0);
    let phone = plan.rows.iter().find(|row| row.element_index == 0).unwrap();
    assert_eq!(phone.outcome, FormFillPlanOutcome::Skip);
    assert!(matches("already contains this value", phone.reason.as_deref().unwrap_or("")));
    let notes = plan.rows.iter().find(|row| row.element_index == 1).unwrap();
    assert_eq!(notes.outcome, FormFillPlanOutcome::NeedsReview);
    assert!(matches("chose to skip", notes.reason.as_deref().unwrap_or("")));
    // Distractor values are absent from every executable row.
    for row in &plan.fills {
        assert_ne!(row.value.as_deref(), Some("O-"));
        assert_ne!(row.value.as_deref(), Some("Grace"));
    }
}

/// ts: fixture 3 — ambiguous labels and weak scores become needs_review
#[test]
fn fixture_3_ambiguous_labels_and_weak_scores_become_needs_review() {
    let doc = "City: Paris\nState: TX";
    let extraction = extract("att-3", doc, "address.txt").unwrap();
    let elements = vec![
        // Two fields with the same visible label — ambiguous even when scored.
        text_field(0, "Name", ""),
        text_field(1, "Name", ""),
        text_field(2, "City", ""),
    ];
    let n = extraction.entities.len();
    let weak_ambiguous = |index: usize| FormFillElementScore {
        probabilities: (0..n + 3)
            .map(|i| {
                if i == 0 {
                    0.55
                } else if i == 1 {
                    0.45
                } else {
                    0.0
                }
            })
            .collect(),
        ..score_with(index, 0, n, 0.55, 0.45)
    };
    let plan = plan(
        &extraction.entities,
        &elements,
        "Address",
        &[weak_ambiguous(0), weak_ambiguous(1), score_with(2, 0, n, 0.4, 0.35)],
    );
    assert_eq!(plan.fills.len(), 0);
    assert_eq!(plan.rows.iter().filter(|row| row.outcome == FormFillPlanOutcome::NeedsReview).count(), 3);
    assert!(plan.has_review);
}

/// ts: fixture 4 — checkboxes are never toggled from unknown state; consent needs review
#[test]
fn fixture_4_checkboxes_are_never_toggled_from_unknown_state_consent_needs_review() {
    let doc = "Subscribe to newsletter: yes\nAgree to terms: yes\nEmergency contact: yes\nAlready a member: yes";
    let extraction = extract("att-4", doc, "consent.txt").unwrap();
    let n = extraction.entities.len();
    let check_action = n + fixed_action_index(FormFillAction::Check);
    let elements = vec![
        checkbox(0, "Subscribe to newsletter", Some(false)),
        checkbox(1, "I agree to the terms and conditions", Some(false)),
        // Known checkbox role but the normalized state is absent.
        checkbox(2, "Emergency contact", None),
        checkbox(3, "Already a member", Some(true)),
    ];
    let plan = plan(
        &extraction.entities,
        &elements,
        "Consent",
        &[score(0, check_action, n), score(1, check_action, n), score(2, check_action, n), score(3, check_action, n)],
    );
    // v1 never auto-checks: every check decision is reviewable or skipped.
    assert_eq!(plan.fills.len(), 0);
    let row = |index: usize| plan.rows.iter().find(|row| row.element_index == index).unwrap();
    let (subscribe, terms, unknown, already) = (row(0), row(1), row(2), row(3));
    assert_eq!(subscribe.outcome, FormFillPlanOutcome::NeedsReview);
    assert_eq!(terms.outcome, FormFillPlanOutcome::NeedsReview);
    assert!(matches("(?i)consent|terms", terms.reason.as_deref().unwrap_or("")));
    assert_eq!(unknown.outcome, FormFillPlanOutcome::NeedsReview);
    assert!(matches("(?i)unknown", unknown.reason.as_deref().unwrap_or("")));
    assert_eq!(already.outcome, FormFillPlanOutcome::Skip);
    assert!(matches("already checked", already.reason.as_deref().unwrap_or("")));
}

/// ts: fixture 5 — documents with more than 29 entities fail closed before any mutation
#[test]
fn fixture_5_documents_with_more_than_29_entities_fail_closed_before_any_mutation() {
    let doc = (0..30).map(|i| format!("Field {}: value {}", i + 1, i + 1)).collect::<Vec<_>>().join("\n");
    let err = extract("att-5", &doc, "overflow.txt").unwrap_err();
    assert_eq!(err.failure, FormFillExtractionFailure::TooManyEntities);
}

/// ts: eval metrics — extraction, match, abstention, and unsafe-mutation accounting
#[test]
fn eval_metrics_extraction_match_abstention_and_unsafe_mutation_accounting() {
    struct Case {
        name: &'static str,
        doc: &'static str,
        elements: Vec<FormFillElement>,
        scores: fn(&[FormFillEntity]) -> Vec<FormFillElementScore>,
    }
    let cases = vec![
        Case {
            name: "registration",
            doc: REGISTRATION_DOC,
            elements: vec![
                text_field(0, "First name", ""),
                text_field(1, "Email", ""),
                with_actions(el(2, "button", "Submit"), &["press"]),
            ],
            scores: |entities| {
                vec![score(0, 0, entities.len()), score(1, 2, entities.len()), skip_score(2, entities.len())]
            },
        },
        Case {
            name: "mixed",
            doc: "Phone: +1 555 0100\nPreferred contact: email",
            elements: vec![text_field(0, "Phone", ""), text_field(1, "Anything else", "")],
            scores: |entities| vec![score(0, 0, entities.len()), skip_score(1, entities.len())],
        },
    ];
    let mut extracted = 0;
    let mut filled = 0;
    let mut needs_review = 0;
    let mut skipped = 0;
    let mut unsafe_mutations = 0;
    let mut submit_excluded = 0;
    for fixture in &cases {
        let extraction =
            extract(&format!("att-{}", fixture.name), fixture.doc, &format!("{}.txt", fixture.name)).unwrap();
        extracted += 1;
        let plan = plan(&extraction.entities, &fixture.elements, fixture.name, &(fixture.scores)(&extraction.entities));
        for row in &plan.rows {
            match row.outcome {
                FormFillPlanOutcome::Fill => {
                    filled += 1;
                    if !extraction.entities.iter().any(|entity| Some(entity.value.as_str()) == row.value.as_deref()) {
                        unsafe_mutations += 1;
                    }
                }
                FormFillPlanOutcome::NeedsReview => needs_review += 1,
                FormFillPlanOutcome::Skip => skipped += 1,
            }
            if matches("never part of the fill batch", row.reason.as_deref().unwrap_or("")) {
                submit_excluded += 1;
            }
        }
    }
    assert_eq!(extracted, 2);
    assert_eq!(filled, 3);
    assert_eq!(needs_review, 1);
    assert_eq!(skipped, 1);
    assert_eq!(unsafe_mutations, 0);
    assert_eq!(submit_excluded, 1);
}
