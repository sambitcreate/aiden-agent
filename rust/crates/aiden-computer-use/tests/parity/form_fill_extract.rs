//! port-of: main/services/form-fill/extract-core.test.ts

use regex::Regex;

use aiden_computer_use::form_fill::extract::{
    ExtractInput, FORM_FILL_MAX_ENTITIES, FORM_FILL_MAX_LABEL_CHARS, FORM_FILL_MAX_VALUE_CHARS,
    FORM_FILL_TRUNCATION_SUFFIX, FormFillExtraction, FormFillExtractionError, FormFillExtractionFailure,
    FormFillSourceKind, extract_form_fill_entities, normalize_label,
};

const BASE_ATTACHMENT_ID: &str = "att-1";
const BASE_NAME: &str = "patient.txt";
const BASE_SIZE: usize = 100;

fn extract(text: &str) -> Result<FormFillExtraction, FormFillExtractionError> {
    extract_form_fill_entities(ExtractInput {
        attachment_id: BASE_ATTACHMENT_ID,
        text: Some(text),
        size: BASE_SIZE,
        name: BASE_NAME,
    })
}

fn failure(text: &str) -> FormFillExtractionFailure {
    match extract(text) {
        Ok(result) => panic!("expected {text:?} to fail closed, got {result:?}"),
        Err(error) => error.failure,
    }
}

/// ts: extracts explicit Label: value pairs with provenance
#[test]
fn extracts_explicit_label_value_pairs_with_provenance() {
    let result = extract("First name: Ada\nE-mail: ada@example.com\nPhone: 555-0100\n").unwrap();
    assert_eq!(result.entities.len(), 3);
    assert_eq!(
        result.entities.iter().map(|e| (e.label.as_str(), e.value.as_str(), e.line)).collect::<Vec<_>>(),
        vec![("First name", "Ada", 1), ("E-mail", "ada@example.com", 2), ("Phone", "555-0100", 3)]
    );
    assert_eq!(result.entities[0].source_kind, FormFillSourceKind::Extracted);
    assert_eq!(result.entities[0].index, 0);
    assert!(Regex::new("^[0-9a-f]{64}$").unwrap().is_match(&result.content_hash));
    assert_eq!(result.attachment_id, "att-1");
}

/// ts: preserves values verbatim — no normalization or transformation
#[test]
fn preserves_values_verbatim_no_normalization_or_transformation() {
    let result = extract("Notes:   Ada  Lovelace,  Esq.  \nDOB: 12/10/1815\n").unwrap();
    assert_eq!(result.entities[0].value, "Ada  Lovelace,  Esq.");
    assert_eq!(result.entities[1].value, "12/10/1815");
}

/// ts: values may contain colons; label is split at the first colon
#[test]
fn values_may_contain_colons_label_is_split_at_the_first_colon() {
    let result = extract("Website: https://example.com:8080/path\n").unwrap();
    assert_eq!(result.entities[0].label, "Website");
    assert_eq!(result.entities[0].value, "https://example.com:8080/path");
}

/// ts: skips comments, blanks, and non-pair lines
#[test]
fn skips_comments_blanks_and_non_pair_lines() {
    let result = extract("# heading\n\nNot a pair\nName: Ada\n// comment\n\n").unwrap();
    assert_eq!(result.entities.len(), 1);
    assert_eq!(result.entities[0].label, "Name");
}

/// ts: empty and whitespace-only documents fail closed
#[test]
fn empty_and_whitespace_only_documents_fail_closed() {
    for text in ["", "   \n\n", "\n"] {
        assert_eq!(failure(text), FormFillExtractionFailure::Empty, "{text:?}");
    }
}

/// ts: documents with no Label: value pairs fail closed
#[test]
fn documents_with_no_label_value_pairs_fail_closed() {
    assert_eq!(failure("just prose\nmore prose"), FormFillExtractionFailure::NoEntities);
}

/// ts: binary content fails closed
#[test]
fn binary_content_fails_closed() {
    assert_eq!(failure("a\0b\nName: Ada"), FormFillExtractionFailure::Binary);
}

/// ts: truncated attachment content fails closed
#[test]
fn truncated_attachment_content_fails_closed() {
    assert_eq!(failure(&format!("Name: Ada{FORM_FILL_TRUNCATION_SUFFIX}")), FormFillExtractionFailure::Truncated);
}

/// ts: oversized attachments fail closed
#[test]
fn oversized_attachments_fail_closed() {
    let error = extract_form_fill_entities(ExtractInput {
        attachment_id: BASE_ATTACHMENT_ID,
        text: Some("Name: Ada"),
        size: 300 * 1024,
        name: BASE_NAME,
    })
    .unwrap_err();
    assert_eq!(error.failure, FormFillExtractionFailure::TooLarge);
}

/// ts: conflicting duplicate labels fail closed; identical duplicates are noted
#[test]
fn conflicting_duplicate_labels_fail_closed_identical_duplicates_are_noted() {
    assert_eq!(failure("Name: Ada\nname: Grace"), FormFillExtractionFailure::ConflictingDuplicates);
    let ok = extract("Name: Ada\nNAME: Ada").unwrap();
    assert_eq!(ok.entities.len(), 1);
    assert_eq!(ok.issues.len(), 1);
    assert!(Regex::new("Duplicate").unwrap().is_match(&ok.issues[0]), "{}", ok.issues[0]);
}

/// ts: exactly ${FORM_FILL_MAX_ENTITIES} entities pass; one more fails closed
#[test]
fn exactly_max_entities_pass_one_more_fails_closed() {
    let ok = (0..FORM_FILL_MAX_ENTITIES).map(|i| format!("Field {i}: v{i}")).collect::<Vec<_>>().join("\n");
    assert_eq!(extract(&ok).unwrap().entities.len(), FORM_FILL_MAX_ENTITIES);
    let over = format!("{ok}\nField {FORM_FILL_MAX_ENTITIES}: v");
    assert_eq!(failure(&over), FormFillExtractionFailure::TooManyEntities);
}

/// ts: oversized labels and values are skipped with an issue, not silently kept
#[test]
fn oversized_labels_and_values_are_skipped_with_an_issue_not_silently_kept() {
    let text = [
        "Name: Ada".to_owned(),
        format!("{}: v", "L".repeat(FORM_FILL_MAX_LABEL_CHARS + 1)),
        format!("Notes: {}", "v".repeat(FORM_FILL_MAX_VALUE_CHARS + 1)),
    ]
    .join("\n");
    let result = extract(&text).unwrap();
    assert_eq!(result.entities.len(), 1);
    assert_eq!(result.entities[0].label, "Name");
    assert_eq!(result.issues.len(), 2);
}

/// ts: unsupported types: undefined text fails closed as empty
#[test]
fn unsupported_types_undefined_text_fails_closed_as_empty() {
    let error =
        extract_form_fill_entities(ExtractInput { attachment_id: "a", name: "photo.png", size: 10, text: None })
            .unwrap_err();
    assert_eq!(error.failure, FormFillExtractionFailure::Empty);
}

/// ts: normalizeLabel is only for de-duplication
#[test]
fn normalize_label_is_only_for_de_duplication() {
    assert_eq!(normalize_label("  First   Name "), "first name");
    assert_eq!(normalize_label("E-MAIL"), "e-mail");
}

/// ts: rejects invisible format character U+${invisible.codePointAt(0)!.toString(16)} before value trimming
#[test]
fn rejects_invisible_format_character_before_value_trimming() {
    for invisible in ['\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{00ad}', '\u{feff}', '\u{e0001}'] {
        for text in [format!("Name: Ada{invisible}Lovelace"), format!("Name: Ada{invisible}")] {
            assert_eq!(
                failure(&text),
                FormFillExtractionFailure::UnsafeText,
                "U+{:x} in {text:?}",
                u32::from(invisible)
            );
        }
    }
}
