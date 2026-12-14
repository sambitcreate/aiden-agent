//! port-of: main/services/form-fill/planner-core.test.ts

use regex::Regex;

use aiden_computer_use::form_fill::extract::{FormFillEntity, FormFillSourceKind};
use aiden_computer_use::form_fill::planner::{
    FormFillAction, FormFillElement, FormFillElementScore, FormFillPlan, FormFillPlanOutcome,
    FormFillPlannerThresholds, decode_option, filter_actionable, is_submit_control, plan_form_fill, render_context,
    render_options, truncate_utf8,
};

fn entity(label: &str, value: &str) -> FormFillEntity {
    FormFillEntity {
        index: 0,
        label: label.to_owned(),
        value: value.to_owned(),
        line: 1,
        source_kind: FormFillSourceKind::Extracted,
    }
}

fn element(index: usize, role: &str, label: &str) -> FormFillElement {
    FormFillElement { index, role: Some(role.to_owned()), label: Some(label.to_owned()), ..FormFillElement::default() }
}

fn text_element(index: usize, role: &str, label: &str, value: &str) -> FormFillElement {
    FormFillElement { value: Some(value.to_owned()), ..element(index, role, label) }
}

/// A score that argmaxes `selected` with a confident top and margin.
fn score(element_index: usize, option_count: usize, selected: usize) -> FormFillElementScore {
    let mut probabilities = vec![0.01; option_count];
    probabilities[selected] = 0.9;
    FormFillElementScore {
        element_index,
        selected_index: selected as i64,
        probabilities,
        context_was_truncated: false,
        truncated_option_indices: Vec::new(),
    }
}

fn plan(entities: &[FormFillEntity], elements: &[FormFillElement], scores: &[FormFillElementScore]) -> FormFillPlan {
    plan_form_fill(entities, elements, "F", scores, FormFillPlannerThresholds::default())
}

fn matches(pattern: &str, text: Option<&str>) -> bool {
    Regex::new(pattern).unwrap().is_match(text.unwrap_or(""))
}

// ---- Upstream rendering fidelity --------------------------------------------

/// ts: renderContext matches the upstream byte format
#[test]
fn render_context_matches_the_upstream_byte_format() {
    let ctx =
        render_context("Northwind Clinic - New Patient Registration", &text_element(0, "Edit", "First name", ""), "");
    assert_eq!(
        ctx,
        "TASK fill the form from the document, then submit\n\
         FORM Northwind Clinic - New Patient Registration\n\
         ELEMENT Edit \"First name\" value=\"\""
    );
}

/// ts: renderContext renders checkbox state and truncates like upstream
#[test]
fn render_context_renders_checkbox_state_and_truncates_like_upstream() {
    let ctx = render_context("F", &FormFillElement { checked: Some(false), ..element(0, "CheckBox", "Consent") }, "");
    assert_eq!(
        ctx,
        "TASK fill the form from the document, then submit\nFORM F\nELEMENT CheckBox \"Consent\" unchecked"
    );
    let long = render_context("F", &text_element(0, "Edit", &"x".repeat(100), &"y".repeat(60)), "");
    assert!(long.contains(&format!("\"{}\"", "x".repeat(72))));
    assert!(long.contains(&format!("value=\"{}\"", "y".repeat(48))));
}

/// ts: renderOptions appends fixed actions after entity fills
#[test]
fn render_options_appends_fixed_actions_after_entity_fills() {
    let entities = [entity("Name", "Ada"), entity("DOB", "1815")];
    assert_eq!(render_options(&entities), vec!["fill Name: Ada", "fill DOB: 1815", "check", "click", "skip"]);
}

/// ts: decodeOption only decodes valid indices
#[test]
fn decode_option_only_decodes_valid_indices() {
    assert_eq!(decode_option(0, 2), Ok((FormFillAction::Fill, Some(0))));
    assert_eq!(decode_option(1, 2), Ok((FormFillAction::Fill, Some(1))));
    assert_eq!(decode_option(2, 2), Ok((FormFillAction::Check, None)));
    assert_eq!(decode_option(3, 2), Ok((FormFillAction::Click, None)));
    assert_eq!(decode_option(4, 2), Ok((FormFillAction::Skip, None)));
    // TS also rejects 1.5 and NaN; `selected_index` is an `i64`, so a
    // non-integer index cannot reach `decode_option` in Rust.
    for bad in [-1, 5] {
        assert!(decode_option(bad, 2).is_err(), "{bad}");
    }
}

/// ts: truncateUtf8 stops at the last complete code point and flags truncation
#[test]
fn truncate_utf8_stops_at_the_last_complete_code_point_and_flags_truncation() {
    let (text, truncated) = truncate_utf8(&format!("{}\u{1f642}", "a".repeat(223)), 224);
    assert!(truncated);
    assert!(text.len() <= 224);
    assert_eq!(text, "a".repeat(223));
    assert!(!truncate_utf8("short", 224).1);
}

// ---- Planning outcomes --------------------------------------------------------

/// ts: a matching empty text field produces a verbatim fill
#[test]
fn a_matching_empty_text_field_produces_a_verbatim_fill() {
    let entities = [entity("First name", "Ada")];
    let elements = [text_element(3, "AXTextField", "First name", "")];
    let plan = plan(&entities, &elements, &[score(3, entities.len() + 3, 0)]);
    assert_eq!(plan.fills.len(), 1);
    let row = &plan.fills[0];
    assert_eq!(row.element_index, 3);
    assert_eq!(row.value.as_deref(), Some("Ada"));
    assert_eq!(row.source.as_ref().map(|s| s.label.as_str()), Some("First name"));
    assert_eq!(row.source.as_ref().map(|s| s.line), Some(1));
}

/// ts: skip-wins, low probability, and small margin all become needs_review
#[test]
fn skip_wins_low_probability_and_small_margin_all_become_needs_review() {
    let entities = [entity("Name", "Ada")];
    let option_count = entities.len() + 3;
    let el = [text_element(1, "Edit", "Name", "")];

    // skip wins
    let p = plan(&entities, &el, &[score(1, option_count, entities.len() + 2)]);
    assert_eq!(p.rows[0].outcome, FormFillPlanOutcome::NeedsReview);

    // low top probability
    let low = FormFillElementScore { probabilities: vec![0.3, 0.25, 0.25, 0.2], ..score(1, option_count, 0) };
    let p = plan(&entities, &el, &[low]);
    assert_eq!(p.rows[0].outcome, FormFillPlanOutcome::NeedsReview);
    assert!(matches("confident", p.rows[0].reason.as_deref()));

    // small margin
    let tight = FormFillElementScore { probabilities: vec![0.5, 0.4, 0.05, 0.05], ..score(1, option_count, 0) };
    let p = plan(&entities, &el, &[tight]);
    assert_eq!(p.rows[0].outcome, FormFillPlanOutcome::NeedsReview);
}

/// ts: material truncation routes to needs_review
#[test]
fn material_truncation_routes_to_needs_review() {
    let entities = [entity("Name", "Ada")];
    let el = [text_element(1, "Edit", "Name", "")];
    let truncated = FormFillElementScore { context_was_truncated: true, ..score(1, entities.len() + 3, 0) };
    let p = plan(&entities, &el, &[truncated]);
    assert_eq!(p.rows[0].outcome, FormFillPlanOutcome::NeedsReview);
    assert!(matches("truncated", p.rows[0].reason.as_deref()));
}

/// ts: already-populated fields: identical skips, different needs review
#[test]
fn already_populated_fields_identical_skips_different_needs_review() {
    let entities = [entity("Name", "Ada")];
    let same = text_element(1, "Edit", "Name", "Ada");
    let different = text_element(2, "Edit", "Name", "Grace");
    let p = plan(&entities, &[same, different], &[score(1, 4, 0), score(2, 4, 0)]);
    assert_eq!(p.rows[0].outcome, FormFillPlanOutcome::Skip);
    assert_eq!(p.rows[1].outcome, FormFillPlanOutcome::NeedsReview);
    assert_eq!(p.fills.len(), 0);
}

/// ts: submit buttons are recognized but never planned
#[test]
fn submit_buttons_are_recognized_but_never_planned() {
    let entities = [entity("Name", "Ada")];
    let submit = element(9, "AXButton", "Submit");
    assert!(is_submit_control(&submit));
    // model wants "click" — still never planned
    let p = plan(&entities, &[submit], &[score(9, 4, 3)]);
    assert_eq!(p.rows[0].outcome, FormFillPlanOutcome::Skip);
    assert_eq!(p.fills.len(), 0);
}

/// ts: checkboxes: unknown state never toggles, consequential labels review
#[test]
fn checkboxes_unknown_state_never_toggles_consequential_labels_review() {
    let entities = [entity("Name", "Ada")];
    let option_count = 4;
    let checkbox = |label: &str, checked: Option<bool>| FormFillElement { checked, ..element(0, "AXCheckBox", label) };
    let cases: Vec<(FormFillElement, FormFillPlanOutcome)> = vec![
        (checkbox("Reminders", None), FormFillPlanOutcome::NeedsReview),
        (checkbox("I agree to the terms", Some(false)), FormFillPlanOutcome::NeedsReview),
        (checkbox("Reminders", Some(true)), FormFillPlanOutcome::Skip),
        (
            FormFillElement { actions: Some(vec!["AXPress".to_owned()]), ..checkbox("Reminders", Some(false)) },
            FormFillPlanOutcome::NeedsReview,
        ),
        // check on non-checkbox
        (element(0, "Edit", "Name"), FormFillPlanOutcome::NeedsReview),
    ];
    for (i, (overrides, expected)) in cases.into_iter().enumerate() {
        let el = FormFillElement { index: i + 1, ..overrides };
        // model picked "check"
        let p = plan(&entities, &[el], &[score(i + 1, option_count, entities.len())]);
        assert_eq!(p.rows[0].outcome, expected, "case {i}");
    }
}

/// ts: fills never come from outside the source set
#[test]
fn fills_never_come_from_outside_the_source_set() {
    let entities = [entity("Name", "Ada")];
    let el = [text_element(1, "Edit", "Name", "")];
    // selectedIndex beyond valid range → needs_review, never an invented fill.
    let out_of_range =
        FormFillElementScore { selected_index: 4, probabilities: vec![0.2, 0.1, 0.1, 0.1, 0.5], ..score(1, 4, 0) };
    let p = plan(&entities, &el, &[out_of_range]);
    assert_eq!(p.rows[0].outcome, FormFillPlanOutcome::NeedsReview);
    assert_eq!(p.fills.len(), 0);
}

/// ts: non-actionable elements are excluded; fills order deterministically
#[test]
fn non_actionable_elements_are_excluded_fills_order_deterministically() {
    let entities = [entity("A", "1"), entity("B", "2")];
    let elements =
        [text_element(5, "Edit", "B", ""), element(2, "StaticText", "label"), text_element(1, "Edit", "A", "")];
    let p = plan(&entities, &elements, &[score(5, 5, 1), score(1, 5, 0)]);
    assert_eq!(p.fills.iter().map(|f| f.element_index).collect::<Vec<_>>(), vec![1, 5]);
    assert_eq!(filter_actionable(&elements).len(), 2);
}

/// ts: missing score for an element yields needs_review
#[test]
fn missing_score_for_an_element_yields_needs_review() {
    let p = plan(&[entity("Name", "Ada")], &[text_element(1, "Edit", "Name", "")], &[]);
    assert_eq!(p.rows[0].outcome, FormFillPlanOutcome::NeedsReview);
}

/// ts: thresholds are injectable and validated bounds are respected
#[test]
fn thresholds_are_injectable_and_validated_bounds_are_respected() {
    let entities = [entity("Name", "Ada")];
    let el = [text_element(1, "Edit", "Name", "")];
    let marginal = FormFillElementScore { probabilities: vec![0.55, 0.4, 0.02, 0.03], ..score(1, 4, 0) };
    let lenient = plan_form_fill(
        &entities,
        &el,
        "F",
        &[marginal],
        FormFillPlannerThresholds { min_margin: 0.1, ..FormFillPlannerThresholds::default() },
    );
    assert_eq!(lenient.rows[0].outcome, FormFillPlanOutcome::Fill);
}
