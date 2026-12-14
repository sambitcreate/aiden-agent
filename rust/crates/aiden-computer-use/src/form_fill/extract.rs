//! Bounded extraction of explicit `Label: value` pairs (`main/services/form-fill/extract-core.ts`).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Maximum source document byte size (256 KiB).
pub const FORM_FILL_MAX_DOCUMENT_BYTES: usize = 256 * 1024;
/// Maximum label length in UTF-16 code units.
pub const FORM_FILL_MAX_LABEL_CHARS: usize = 96;
/// Maximum value length in UTF-16 code units.
pub const FORM_FILL_MAX_VALUE_CHARS: usize = 256;
/// Maximum line length in UTF-16 code units.
pub const FORM_FILL_MAX_LINE_CHARS: usize = 8 * 1024;
/// Maximum extracted entities (32 scorer options - 3 fixed actions).
pub const FORM_FILL_MAX_ENTITIES: usize = 29;
/// Truncation marker appended by attachment loader.
pub const FORM_FILL_TRUNCATION_SUFFIX: &str = "\n\u{2026} [truncated]";

/// JavaScript `\s` (WhiteSpace + LineTerminator); unlike Rust's `\s` it includes U+FEFF and
/// excludes U+0085.
const JS_WS_CLASS: &str =
    r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// `/^([^:\n]{1,}?):\s+(.+)$/u` with JavaScript's `\s` and `.` (no line terminators).
static LABEL_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^([^:\n]+?):[{JS_WS_CLASS}]+([^\n\r\x{{2028}}\x{{2029}}]+)$"))
        .unwrap_or_else(|e| panic!("valid regex: {e}"))
});
static FORMAT_CHAR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{Cf}").unwrap_or_else(|e| panic!("valid regex: {e}")));
static LINE_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\r\n|\r|\n").unwrap_or_else(|e| panic!("valid regex: {e}")));
static WS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("[{JS_WS_CLASS}]+")).unwrap_or_else(|e| panic!("valid regex: {e}")));

pub(crate) fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `String.prototype.trim`.
pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// Source kind of an extracted entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFillSourceKind {
    /// Verbatim extracted from source document.
    Extracted,
    /// Derived (unused in v1).
    Derived,
}

/// One extracted `Label: value` entity (`FormFillEntity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillEntity {
    /// Zero-based position in document order.
    pub index: usize,
    /// Exact label text minus surrounding whitespace.
    pub label: String,
    /// Exact value text minus surrounding whitespace.
    pub value: String,
    /// 1-based source line number.
    pub line: usize,
    /// Source kind (always `Extracted` in v1).
    pub source_kind: FormFillSourceKind,
}

/// Extraction result (`FormFillExtraction`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillExtraction {
    /// Attachment id.
    pub attachment_id: String,
    /// SHA-256 hex digest of the exact source text.
    pub content_hash: String,
    /// Extracted entities in document order.
    pub entities: Vec<FormFillEntity>,
    /// Non-fatal warnings shown on the review card.
    pub issues: Vec<String>,
}

/// Failure codes (`FormFillExtractionFailure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFillExtractionFailure {
    /// Unsupported attachment kind or extension.
    UnsupportedType,
    /// Empty or whitespace-only document.
    Empty,
    /// Binary / NUL / non-character bytes.
    Binary,
    /// Invisible Unicode format characters (`\p{Cf}`).
    UnsafeText,
    /// Truncated attachment content.
    Truncated,
    /// Declared size exceeds limit.
    TooLarge,
    /// More than 29 entities.
    TooManyEntities,
    /// Same normalized label with conflicting values.
    ConflictingDuplicates,
    /// No `Label: value` lines found.
    NoEntities,
}

impl FormFillExtractionFailure {
    /// Wire string representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedType => "unsupported_type",
            Self::Empty => "empty",
            Self::Binary => "binary",
            Self::UnsafeText => "unsafe_text",
            Self::Truncated => "truncated",
            Self::TooLarge => "too_large",
            Self::TooManyEntities => "too_many_entities",
            Self::ConflictingDuplicates => "conflicting_duplicates",
            Self::NoEntities => "no_entities",
        }
    }
}

/// Error returned by [`extract_form_fill_entities`].
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct FormFillExtractionError {
    /// Failure classification.
    pub failure: FormFillExtractionFailure,
    /// User-facing message.
    pub message: String,
}

impl FormFillExtractionError {
    /// Creates an extraction error.
    #[must_use]
    pub fn new(failure: FormFillExtractionFailure, message: impl Into<String>) -> Self {
        Self { failure, message: message.into() }
    }
}

/// SHA-256 hex digest of UTF-8 text (`formFillContentHash`).
#[must_use]
pub fn form_fill_content_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Input to [`extract_form_fill_entities`].
#[derive(Debug, Clone)]
pub struct ExtractInput<'a> {
    /// Attachment id.
    pub attachment_id: &'a str,
    /// Optional document text.
    pub text: Option<&'a str>,
    /// Declared file size in bytes.
    pub size: usize,
    /// Attachment display name.
    pub name: &'a str,
}

/// Extracts `Label: value` entities (`extractFormFillEntities`).
pub fn extract_form_fill_entities(input: ExtractInput<'_>) -> Result<FormFillExtraction, FormFillExtractionError> {
    let text = input.text.unwrap_or("");
    let name = input.name;
    if input.size > FORM_FILL_MAX_DOCUMENT_BYTES {
        return Err(FormFillExtractionError::new(
            FormFillExtractionFailure::TooLarge,
            format!("{name} is too large to use for form filling."),
        ));
    }
    if text.is_empty() || js_trim(text).is_empty() {
        return Err(FormFillExtractionError::new(
            FormFillExtractionFailure::Empty,
            format!("{name} does not contain any text to fill from."),
        ));
    }
    if text.chars().any(|c| matches!(c, '\0' | '\u{fffe}' | '\u{ffff}')) {
        return Err(FormFillExtractionError::new(
            FormFillExtractionFailure::Binary,
            format!("{name} is not a plain-text document."),
        ));
    }
    if text.ends_with(FORM_FILL_TRUNCATION_SUFFIX.trim_end()) || text.ends_with(FORM_FILL_TRUNCATION_SUFFIX) {
        return Err(FormFillExtractionError::new(
            FormFillExtractionFailure::Truncated,
            format!("{name} is too large \u{2014} its content was truncated when attached."),
        ));
    }

    let mut entities: Vec<FormFillEntity> = Vec::new();
    let mut issues: Vec<String> = Vec::new();
    let mut by_normalized: BTreeMap<String, usize> = BTreeMap::new();
    for (index, raw) in LINE_SPLIT_RE.split(text).enumerate() {
        let line_no = index + 1;
        if raw.encode_utf16().count() > FORM_FILL_MAX_LINE_CHARS {
            issues.push(format!("Line {line_no} was too long and was skipped."));
            continue;
        }
        let trimmed = js_trim(raw);
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        let Some(caps) = LABEL_VALUE.captures(raw) else {
            continue;
        };
        if FORMAT_CHAR_RE.is_match(raw) {
            return Err(FormFillExtractionError::new(
                FormFillExtractionFailure::UnsafeText,
                format!("Line {line_no} contains invisible format characters and cannot be approved."),
            ));
        }
        let label = js_trim(caps.get(1).map_or("", |m| m.as_str()));
        let value = js_trim(caps.get(2).map_or("", |m| m.as_str()));
        if label.is_empty() || value.is_empty() {
            continue;
        }
        if label.encode_utf16().count() > FORM_FILL_MAX_LABEL_CHARS
            || value.encode_utf16().count() > FORM_FILL_MAX_VALUE_CHARS
        {
            issues.push(format!("Line {line_no} has an oversized label or value and was skipped."));
            continue;
        }
        let normalized = normalize_label(label);
        if let Some(&existing_idx) = by_normalized.get(&normalized) {
            let existing = &entities[existing_idx];
            if existing.value == value {
                issues.push(format!("Duplicate \u{201c}{label}\u{201d} on line {line_no} was ignored."));
                continue;
            }
            return Err(FormFillExtractionError::new(
                FormFillExtractionFailure::ConflictingDuplicates,
                format!(
                    "{name} gives conflicting values for \u{201c}{}\u{201d} (lines {} and {line_no}).",
                    existing.label, existing.line
                ),
            ));
        }
        let entity = FormFillEntity {
            index: entities.len(),
            label: label.to_owned(),
            value: value.to_owned(),
            line: line_no,
            source_kind: FormFillSourceKind::Extracted,
        };
        by_normalized.insert(normalized, entity.index);
        entities.push(entity);
    }

    if entities.is_empty() {
        return Err(FormFillExtractionError::new(
            FormFillExtractionFailure::NoEntities,
            format!("{name} does not contain any \u{201c}Label: value\u{201d} lines."),
        ));
    }
    if entities.len() > FORM_FILL_MAX_ENTITIES {
        return Err(FormFillExtractionError::new(
            FormFillExtractionFailure::TooManyEntities,
            format!("{name} has {} fields; form fill supports at most {FORM_FILL_MAX_ENTITIES}.", entities.len()),
        ));
    }

    Ok(FormFillExtraction {
        attachment_id: input.attachment_id.to_owned(),
        content_hash: form_fill_content_hash(text),
        entities,
        issues,
    })
}

/// Normalizes a label for duplicate detection (`normalizeLabel`).
#[must_use]
pub fn normalize_label(label: &str) -> String {
    WS_RE.replace_all(&js_trim(label).to_lowercase(), " ").into_owned()
}
