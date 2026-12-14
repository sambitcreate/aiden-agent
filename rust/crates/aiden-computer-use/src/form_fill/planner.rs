//! Upstream CUA-S1 planner semantics + Aiden's needs-review policy
//! (`main/services/form-fill/planner-core.ts`).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::form_fill::extract::{FormFillEntity, is_js_whitespace, js_trim};

/// Context tensor byte cap.
pub const FORM_FILL_CONTEXT_BYTES: usize = 224;
/// Option tensor byte cap.
pub const FORM_FILL_OPTION_BYTES: usize = 96;
/// Fixed trailing actions in option list.
pub const FORM_FILL_FIXED_ACTIONS: [FormFillAction; 3] =
    [FormFillAction::Check, FormFillAction::Click, FormFillAction::Skip];

const ACTIONABLE_ROLES: [&str; 9] =
    ["button", "checkbox", "combobox", "edit", "textfield", "axbutton", "axcheckbox", "axcombobox", "axtextfield"];
const SUBMIT_CONTROL_ROLES: [&str; 2] = ["button", "axbutton"];
const SUBMIT_CONTROL_LABELS: [&str; 2] = ["submit", "submit form"];
const CHECKBOX_ROLES: [&str; 2] = ["checkbox", "axcheckbox"];

static WORD_TOKENS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+").unwrap_or_else(|e| panic!("valid regex: {e}")));
static CONSEQUENTIAL_CHECKBOX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(consent|terms|conditions|agree|agreement|legal|waiver|liability|privacy|policy|subscribe|newsletter|marketing|opt[\s-]?in|opt[\s-]?out|share my|third[\s-]?party|sms|texts|alerts)\b")
        .unwrap_or_else(|e| panic!("valid regex: {e}"))
});
static TOGGLE_ACTION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)press|click|toggle|check").unwrap_or_else(|e| panic!("valid regex: {e}")));

/// `FormFillAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFillAction {
    /// Fill text value.
    Fill,
    /// Check checkbox.
    Check,
    /// Click button.
    Click,
    /// Skip element.
    Skip,
}

impl FormFillAction {
    /// Wire string representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fill => "fill",
            Self::Check => "check",
            Self::Click => "click",
            Self::Skip => "skip",
        }
    }

    /// Sort order (`ACTION_ORDER`).
    #[must_use]
    pub fn order(self) -> u8 {
        match self {
            Self::Fill => 0,
            Self::Check => 1,
            Self::Click => 2,
            Self::Skip => 3,
        }
    }
}

/// Element bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FormFillBounds {
    /// X coordinate.
    pub x: f64,
    /// Y coordinate.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// Planner-facing element view (`FormFillElement`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FormFillElement {
    /// Element index in capture.
    pub index: usize,
    /// Snapshot-bound token.
    pub token: Option<String>,
    /// Screen frame.
    pub frame: Option<FormFillBounds>,
    /// Parent element index.
    pub parent_index: Option<usize>,
    /// Tree depth.
    pub depth: Option<usize>,
    /// Role.
    pub role: Option<String>,
    /// Label.
    pub label: Option<String>,
    /// Current text value.
    pub value: Option<String>,
    /// Checkbox checked state.
    pub checked: Option<bool>,
    /// Advertised AX actions.
    pub actions: Option<Vec<String>>,
}

/// Score produced by the on-device scorer for one element (`FormFillElementScore`).
#[derive(Debug, Clone, PartialEq)]
pub struct FormFillElementScore {
    /// Target element index.
    pub element_index: usize,
    /// Argmax option index.
    pub selected_index: i64,
    /// Probability distribution across rendered options.
    pub probabilities: Vec<f64>,
    /// Whether context exceeded byte limit.
    pub context_was_truncated: bool,
    /// Option indices whose text exceeded byte limit.
    pub truncated_option_indices: Vec<usize>,
}

/// Material truncation policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialTruncation {
    /// Any truncation forces `needs_review`.
    Any,
    /// Ignore truncation.
    Never,
}

/// Planner thresholds (`FormFillPlannerThresholds`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FormFillPlannerThresholds {
    /// Minimum top probability.
    pub min_top_probability: f64,
    /// Minimum margin between top-1 and top-2 probabilities.
    pub min_margin: f64,
    /// Truncation policy.
    pub material_truncation: MaterialTruncation,
}

impl Default for FormFillPlannerThresholds {
    fn default() -> Self {
        Self { min_top_probability: 0.5, min_margin: 0.15, material_truncation: MaterialTruncation::Any }
    }
}

/// UTF-8 byte-cap truncation stopping at the last complete code point (`truncateUtf8`).
#[must_use]
pub fn truncate_utf8(text: &str, max_bytes: usize) -> (String, bool) {
    let bytes = text.as_bytes();
    if bytes.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && (bytes[end] & 0xc0) == 0x80 {
        end -= 1;
    }
    (String::from_utf8_lossy(&bytes[..end]).into_owned(), true)
}

/// Strips underscores and whitespace and lowercases (`normalizeRole`).
#[must_use]
pub fn normalize_role(role: &str) -> String {
    role.chars().filter(|c| *c != '_' && !is_js_whitespace(*c)).collect::<String>().to_lowercase()
}

/// Extracts lowercase alphanumeric tokens joined by spaces (`normalizedControlLabel`).
#[must_use]
pub fn normalized_control_label(label: &str) -> String {
    let lower = label.to_lowercase();
    WORD_TOKENS_RE.find_iter(&lower).map(|m| m.as_str()).collect::<Vec<_>>().join(" ")
}

/// Returns whether `element` is a Submit button (`isSubmitControl`).
#[must_use]
pub fn is_submit_control(element: &FormFillElement) -> bool {
    let Some(role) = element.role.as_deref().filter(|r| !r.is_empty()) else {
        return false;
    };
    let norm_role = normalize_role(role);
    let norm_label = normalized_control_label(element.label.as_deref().unwrap_or(""));
    SUBMIT_CONTROL_ROLES.contains(&norm_role.as_str()) && SUBMIT_CONTROL_LABELS.contains(&norm_label.as_str())
}

fn slice_utf16(text: &str, max_units: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if count + len > max_units {
            break;
        }
        out.push(ch);
        count += len;
    }
    out
}

/// Upstream `render_context` (`renderContext`).
#[must_use]
pub fn render_context(form_title: &str, element: &FormFillElement, placeholder: &str) -> String {
    let role = element.role.as_deref().unwrap_or("");
    let state = if normalize_role(role) == "checkbox" || role == "CheckBox" {
        if element.checked == Some(true) { "checked".to_owned() } else { "unchecked".to_owned() }
    } else {
        format!("value=\"{}\"", slice_utf16(element.value.as_deref().unwrap_or(""), 48))
    };
    let hint =
        if placeholder.is_empty() { String::new() } else { format!(" hint=\"{}\"", slice_utf16(placeholder, 72)) };
    format!(
        "TASK fill the form from the document, then submit\nFORM {}\nELEMENT {} \"{}\" {}{}",
        slice_utf16(form_title, 64),
        role,
        slice_utf16(element.label.as_deref().unwrap_or(""), 72),
        state,
        hint
    )
}

/// Upstream `render_options` (`renderOptions`).
#[must_use]
pub fn render_options(entities: &[FormFillEntity]) -> Vec<String> {
    let mut out: Vec<String> = entities.iter().map(|e| format!("fill {}: {}", e.label, e.value)).collect();
    for fixed in FORM_FILL_FIXED_ACTIONS {
        out.push(fixed.as_str().to_owned());
    }
    out
}

/// Upstream `decode` (`decodeOption`).
pub fn decode_option(option_index: i64, entity_count: usize) -> Result<(FormFillAction, Option<usize>), String> {
    let option_count = entity_count + FORM_FILL_FIXED_ACTIONS.len();
    if option_index < 0 || (option_index as usize) >= option_count {
        return Err(format!("Option index {option_index} is outside 0..{}", option_count.saturating_sub(1)));
    }
    let idx = option_index as usize;
    if idx < entity_count {
        return Ok((FormFillAction::Fill, Some(idx)));
    }
    Ok((FORM_FILL_FIXED_ACTIONS[idx - entity_count], None))
}

/// Filters elements to actionable form controls (`filterActionable`).
#[must_use]
pub fn filter_actionable(elements: &[FormFillElement]) -> Vec<FormFillElement> {
    elements
        .iter()
        .filter(|el| {
            el.role.as_deref().is_some_and(|r| !r.is_empty() && ACTIONABLE_ROLES.contains(&normalize_role(r).as_str()))
        })
        .cloned()
        .collect()
}

/// Plan row outcome (`FormFillPlanOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFillPlanOutcome {
    /// Safe text fill.
    Fill,
    /// Requires user review.
    NeedsReview,
    /// Skipped (submit, already filled, non-actionable).
    Skip,
}

impl FormFillPlanOutcome {
    /// Wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fill => "fill",
            Self::NeedsReview => "needs_review",
            Self::Skip => "skip",
        }
    }
}

/// Provenance echoed on a planned fill row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillRowSource {
    /// Source entity index.
    pub entity_index: usize,
    /// Source label.
    pub label: String,
    /// 1-based source line number.
    pub line: usize,
}

/// One planned row (`FormFillPlanRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillPlanRow {
    /// Element index.
    pub element_index: usize,
    /// Snapshot-bound token.
    pub element_token: Option<String>,
    /// Role.
    pub role: String,
    /// Label.
    pub label: String,
    /// Decoded action.
    pub action: FormFillAction,
    /// Outcome.
    pub outcome: FormFillPlanOutcome,
    /// Entity index when `action == Fill`.
    pub entity_index: Option<usize>,
    /// Exact verbatim entity value when `outcome == Fill`.
    pub value: Option<String>,
    /// Human-readable reason when `outcome != Fill`.
    pub reason: Option<String>,
    /// Source provenance.
    pub source: Option<FormFillRowSource>,
}

/// Full plan (`FormFillPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillPlan {
    /// All actionable element rows.
    pub rows: Vec<FormFillPlanRow>,
    /// Executable fill rows in deterministic order.
    pub fills: Vec<FormFillPlanRow>,
    /// True if any row needs review.
    pub has_review: bool,
}

fn top_two(probabilities: &[f64]) -> (f64, f64) {
    let mut first = f64::NEG_INFINITY;
    let mut second = f64::NEG_INFINITY;
    for &p in probabilities {
        if p > first {
            second = first;
            first = p;
        } else if p > second {
            second = p;
        }
    }
    let margin = first - if second == f64::NEG_INFINITY { 0.0 } else { second };
    (first, margin)
}

fn decide_element(
    element: &FormFillElement,
    entities: &[FormFillEntity],
    score: &FormFillElementScore,
    thresholds: FormFillPlannerThresholds,
) -> FormFillPlanRow {
    let make_row = |action: FormFillAction, outcome: FormFillPlanOutcome, reason: Option<&str>| FormFillPlanRow {
        element_index: element.index,
        element_token: element.token.clone(),
        role: element.role.clone().unwrap_or_default(),
        label: element.label.clone().unwrap_or_default(),
        action,
        outcome,
        entity_index: None,
        value: None,
        reason: reason.map(ToOwned::to_owned),
        source: None,
    };

    let role = normalize_role(element.role.as_deref().unwrap_or(""));
    if !ACTIONABLE_ROLES.contains(&role.as_str()) {
        return make_row(FormFillAction::Skip, FormFillPlanOutcome::Skip, Some("Element is not a form control."));
    }
    if is_submit_control(element) {
        return make_row(
            FormFillAction::Skip,
            FormFillPlanOutcome::Skip,
            Some("Submit buttons are never part of the fill batch."),
        );
    }

    let Ok((decoded_action, decoded_entity)) = decode_option(score.selected_index, entities.len()) else {
        return make_row(
            FormFillAction::Skip,
            FormFillPlanOutcome::NeedsReview,
            Some("The model selected an invalid option."),
        );
    };

    let selected_idx = score.selected_index as usize;
    let max_prob = score.probabilities.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if score.probabilities.len() != entities.len() + 3
        || score.probabilities.iter().any(|p| !p.is_finite() || *p < 0.0 || *p > 1.0)
        || score.probabilities.get(selected_idx).copied() != Some(max_prob)
    {
        return make_row(
            FormFillAction::Skip,
            FormFillPlanOutcome::NeedsReview,
            Some("The model returned an invalid score."),
        );
    }
    let (top, margin) = top_two(&score.probabilities);

    if decoded_action == FormFillAction::Skip {
        return make_row(
            FormFillAction::Skip,
            FormFillPlanOutcome::NeedsReview,
            Some("The model chose to skip this field."),
        );
    }
    if top < thresholds.min_top_probability {
        return make_row(
            decoded_action,
            FormFillPlanOutcome::NeedsReview,
            Some("The model was not confident enough to fill this field."),
        );
    }
    if margin < thresholds.min_margin {
        return make_row(
            decoded_action,
            FormFillPlanOutcome::NeedsReview,
            Some("The model could not clearly choose one field value."),
        );
    }
    if thresholds.material_truncation == MaterialTruncation::Any && score.context_was_truncated {
        return make_row(
            decoded_action,
            FormFillPlanOutcome::NeedsReview,
            Some("The field context was truncated before scoring."),
        );
    }
    if score.truncated_option_indices.contains(&selected_idx) {
        return make_row(
            decoded_action,
            FormFillPlanOutcome::NeedsReview,
            Some("The selected option was truncated before scoring."),
        );
    }

    if decoded_action == FormFillAction::Check {
        if !CHECKBOX_ROLES.contains(&role.as_str()) {
            return make_row(
                FormFillAction::Check,
                FormFillPlanOutcome::NeedsReview,
                Some("The model tried to check a non-checkbox control."),
            );
        }
        let Some(checked) = element.checked else {
            return make_row(
                FormFillAction::Check,
                FormFillPlanOutcome::NeedsReview,
                Some("Checkbox state is unknown; it was not toggled."),
            );
        };
        if checked {
            return make_row(FormFillAction::Skip, FormFillPlanOutcome::Skip, Some("Checkbox is already checked."));
        }
        let label = element.label.as_deref().unwrap_or("");
        if CONSEQUENTIAL_CHECKBOX_RE.is_match(label) {
            return make_row(
                FormFillAction::Check,
                FormFillPlanOutcome::NeedsReview,
                Some("This control needs your review (consent, terms, or similar)."),
            );
        }
        let has_toggle = element.actions.as_ref().is_some_and(|acts| acts.iter().any(|a| TOGGLE_ACTION_RE.is_match(a)));
        if !has_toggle {
            return make_row(
                FormFillAction::Check,
                FormFillPlanOutcome::NeedsReview,
                Some("The control does not advertise a toggle action."),
            );
        }
        return make_row(
            FormFillAction::Check,
            FormFillPlanOutcome::NeedsReview,
            Some("Checkbox fills require your confirmation per field."),
        );
    }
    if decoded_action == FormFillAction::Click {
        return make_row(
            FormFillAction::Click,
            FormFillPlanOutcome::NeedsReview,
            Some("This control is not a text field Aiden can fill."),
        );
    }

    let Some(entity_index) = decoded_entity else {
        return make_row(
            FormFillAction::Skip,
            FormFillPlanOutcome::NeedsReview,
            Some("The model selected an entity that does not exist."),
        );
    };
    let Some(entity) = entities.get(entity_index) else {
        return make_row(
            FormFillAction::Skip,
            FormFillPlanOutcome::NeedsReview,
            Some("The model selected an entity that does not exist."),
        );
    };
    let fillable = matches!(
        role.as_str(),
        "edit" | "textfield" | "combobox" | "axedit" | "axtextfield" | "axcombobox" | "axsecuretextfield"
    );
    if !fillable {
        let raw_role = element.role.as_deref().unwrap_or("control");
        return FormFillPlanRow {
            element_index: element.index,
            element_token: element.token.clone(),
            role: element.role.clone().unwrap_or_default(),
            label: element.label.clone().unwrap_or_default(),
            action: FormFillAction::Fill,
            outcome: FormFillPlanOutcome::NeedsReview,
            entity_index: None,
            value: None,
            reason: Some(format!("A {raw_role} cannot be filled with text.")),
            source: None,
        };
    }
    let existing = js_trim(element.value.as_deref().unwrap_or(""));
    if !existing.is_empty() {
        if existing == js_trim(&entity.value) {
            return make_row(
                FormFillAction::Skip,
                FormFillPlanOutcome::Skip,
                Some("Field already contains this value."),
            );
        }
        return make_row(
            FormFillAction::Fill,
            FormFillPlanOutcome::NeedsReview,
            Some("Field already contains a different value."),
        );
    }
    FormFillPlanRow {
        element_index: element.index,
        element_token: element.token.clone(),
        role: element.role.clone().unwrap_or_default(),
        label: element.label.clone().unwrap_or_default(),
        action: FormFillAction::Fill,
        outcome: FormFillPlanOutcome::Fill,
        entity_index: Some(entity_index),
        value: Some(entity.value.clone()),
        reason: None,
        source: Some(FormFillRowSource { entity_index, label: entity.label.clone(), line: entity.line }),
    }
}

/// Builds the full form-fill plan (`planFormFill`).
#[must_use]
pub fn plan_form_fill(
    entities: &[FormFillEntity],
    elements: &[FormFillElement],
    _form_title: &str,
    scores: &[FormFillElementScore],
    thresholds: FormFillPlannerThresholds,
) -> FormFillPlan {
    let actionable = filter_actionable(elements);
    let score_by_idx: BTreeMap<usize, &FormFillElementScore> = scores.iter().map(|s| (s.element_index, s)).collect();
    let mut rows = Vec::with_capacity(actionable.len());
    for element in &actionable {
        if let Some(score) = score_by_idx.get(&element.index) {
            rows.push(decide_element(element, entities, score, thresholds));
        } else {
            rows.push(FormFillPlanRow {
                element_index: element.index,
                element_token: element.token.clone(),
                role: element.role.clone().unwrap_or_default(),
                label: element.label.clone().unwrap_or_default(),
                action: FormFillAction::Skip,
                outcome: FormFillPlanOutcome::NeedsReview,
                entity_index: None,
                value: None,
                reason: Some("No model score was returned for this field.".to_owned()),
                source: None,
            });
        }
    }
    let mut fills: Vec<FormFillPlanRow> = rows
        .iter()
        .filter(|r| r.outcome == FormFillPlanOutcome::Fill && r.action == FormFillAction::Fill)
        .cloned()
        .collect();
    fills.sort_by_key(|r| (r.action.order(), r.element_index));
    let has_review = rows.iter().any(|r| r.outcome == FormFillPlanOutcome::NeedsReview);
    FormFillPlan { rows, fills, has_review }
}
