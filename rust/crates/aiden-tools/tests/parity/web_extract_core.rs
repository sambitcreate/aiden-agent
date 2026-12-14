//! port-of: main/services/web-extract-core.test.ts

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_json::{Object, Value, json};
use aiden_tools::web_extract::{
    ExtractCancelled, FieldResult, FieldSpec, PageExtraction, build_web_extract_recap, cite_line,
    extract_web_page_fields, format_web_page_extraction, parse_web_extract_fields, parse_web_extract_recap,
};
use aiden_web::extract_model::{
    ExtractErrorKind, ExtractModel, ExtractModelError, ExtractModelRequest, ExtractModelResponse,
};

const PRICING_PAGE: &str = "\
# Pricing

### Free
$0 / month

### Pro
Pro is $20 per month, billed monthly.
Team | $1,299 / year | up to 1.2k seats
- 14-day free trial
Version 5.3.1 shipped on November 3, 2026.
Support hours: 9:30 am to 5 pm, Monday to Friday.
Launch event: 2026-11-12 at 18:00.
Available in Germany, Japan and Brazil.
Refunds within 30 days.";

#[derive(Debug, Clone)]
struct RecordedRequest {
    page: String,
    fields: Object,
    reference_date: String,
}

struct ScriptedModel {
    answers: Value,
    max_page_chars: usize,
    truncated: bool,
    requests: Mutex<Vec<RecordedRequest>>,
}

impl ScriptedModel {
    fn new(answers: Value, max_page_chars: usize, truncated: bool) -> Self {
        Self { answers, max_page_chars, truncated, requests: Mutex::new(Vec::new()) }
    }
}

impl ExtractModel for ScriptedModel {
    fn id(&self) -> &str {
        "scripted"
    }

    fn max_page_chars(&self) -> usize {
        self.max_page_chars
    }

    fn run(&self, request: &ExtractModelRequest<'_>) -> Result<ExtractModelResponse, ExtractModelError> {
        self.requests.lock().unwrap().push(RecordedRequest {
            page: request.page.to_owned(),
            fields: request.fields.clone(),
            reference_date: request.reference_date.to_owned(),
        });
        Ok(ExtractModelResponse { answers: self.answers.clone(), truncated: self.truncated })
    }
}

struct FailingModel {
    error: ExtractModelError,
}

impl ExtractModel for FailingModel {
    fn id(&self) -> &str {
        "failing"
    }

    fn max_page_chars(&self) -> usize {
        1_000
    }

    fn run(&self, _request: &ExtractModelRequest<'_>) -> Result<ExtractModelResponse, ExtractModelError> {
        Err(self.error)
    }
}

struct CancellableModel {
    return_timeout_if_not_cancelled: bool,
}

impl ExtractModel for CancellableModel {
    fn id(&self) -> &str {
        "slow"
    }

    fn max_page_chars(&self) -> usize {
        1_000
    }

    fn run(&self, request: &ExtractModelRequest<'_>) -> Result<ExtractModelResponse, ExtractModelError> {
        if (request.cancelled)() {
            return Err(ExtractModelError::Cancelled);
        }
        if self.return_timeout_if_not_cancelled {
            return Err(ExtractModelError::Kind(ExtractErrorKind::Timeout));
        }
        Err(ExtractModelError::Cancelled)
    }
}

fn fields_map(pairs: &[(&str, &str)]) -> Value {
    let mut obj = Object::new();
    for (k, v) in pairs {
        obj.insert(*k, Value::from(*v));
    }
    Value::Object(obj)
}

fn extract_on(fields: &[(&str, &str)], answers: Value, page: &str) -> BTreeMap<String, FieldResult> {
    let specs = parse_web_extract_fields(Some(&fields_map(fields))).unwrap();
    let model = ScriptedModel::new(answers, 200_000, false);
    let extraction = extract_web_page_fields(page, &specs, &model, "2026-10-26", &|| false).unwrap();
    match extraction {
        PageExtraction::Fields { fields, .. } => fields.into_iter().collect(),
        PageExtraction::Error(err) => panic!("the scripted model never fails: {err:?}"),
    }
}

fn extract(fields: &[(&str, &str)], answers: Value) -> BTreeMap<String, FieldResult> {
    extract_on(fields, answers, PRICING_PAGE)
}

fn source_line_of(result: &FieldResult) -> Option<&str> {
    match result {
        FieldResult::Extracted { source_line, .. } => Some(source_line.as_str()),
        FieldResult::Uncertain { source_line, .. } => source_line.as_deref(),
        FieldResult::Null => None,
    }
}

fn status_of(result: &FieldResult) -> &'static str {
    match result {
        FieldResult::Extracted { .. } => "extracted",
        FieldResult::Uncertain { .. } => "uncertain",
        FieldResult::Null => "null",
    }
}

/// ts: a confident, well-typed value found on the page is extracted with its source line
#[test]
fn confident_well_typed_value_found_on_page_is_extracted_with_source_line() {
    let fields = extract(
        &[("pro_monthly", "number: Pro plan monthly price"), ("trial", "text: free trial length")],
        json!({
            "pro_monthly": { "value": 20, "confidence": 0.97 },
            "trial": { "value": "14-day free trial", "confidence": 0.91 }
        }),
    );
    assert_eq!(
        fields["pro_monthly"],
        FieldResult::Extracted {
            value: Value::from(20.0),
            confidence: 0.97,
            source_line: "Pro is $20 per month, billed monthly.".to_owned(),
        }
    );
    assert_eq!(
        fields["trial"],
        FieldResult::Extracted {
            value: Value::from("14-day free trial"),
            confidence: 0.91,
            source_line: "- 14-day free trial".to_owned(),
        }
    );
}

/// ts: a value below the 0.80 threshold is uncertain, still citing the line where it appears
#[test]
fn value_below_threshold_is_uncertain_still_citing_line() {
    let fields = extract(&[("pro_monthly", "number")], json!({ "pro_monthly": { "value": 20, "confidence": 0.55 } }));
    assert_eq!(
        fields["pro_monthly"],
        FieldResult::Uncertain {
            guess: Value::from(20.0),
            confidence: Some(0.55),
            source_line: Some("Pro is $20 per month, billed monthly.".to_owned()),
            not_found: false,
        }
    );
}

/// ts: a confident value that is not on the page is never extracted
#[test]
fn confident_value_not_on_page_is_never_extracted() {
    let fields = extract(
        &[("pro_monthly", "number"), ("plan", "text"), ("ships", "date"), ("seats", "list.number")],
        json!({
            "pro_monthly": { "value": 24, "confidence": 0.99 },
            "plan": { "value": "Enterprise", "confidence": 0.95 },
            "ships": { "value": "2026-11-04", "confidence": 0.93 },
            "seats": { "value": [1200, 5000], "confidence": 0.9 }
        }),
    );
    assert_eq!(
        fields["pro_monthly"],
        FieldResult::Uncertain { guess: Value::from(24.0), confidence: Some(0.99), source_line: None, not_found: true }
    );
    assert_eq!(
        fields["plan"],
        FieldResult::Uncertain {
            guess: Value::from("Enterprise"),
            confidence: Some(0.95),
            source_line: None,
            not_found: true
        }
    );
    assert_eq!(
        fields["ships"],
        FieldResult::Uncertain {
            guess: Value::from("2026-11-04"),
            confidence: Some(0.93),
            source_line: None,
            not_found: true
        }
    );
    assert_eq!(
        fields["seats"],
        FieldResult::Uncertain {
            guess: json!([1200, 5000]),
            confidence: Some(0.9),
            source_line: None,
            not_found: true
        }
    );
}

/// ts: a field the model found no value for is null, whatever guess it sends
#[test]
fn field_model_found_no_value_for_is_null() {
    let fields = extract(
        &[("enterprise", "number: Enterprise price"), ("sla", "text")],
        json!({
            "enterprise": { "value": null, "confidence": 0.9 },
            "sla": { "confidence": 0.2, "p_null": 0.8 }
        }),
    );
    assert_eq!(fields["enterprise"], FieldResult::Null);
    assert_eq!(fields["sla"], FieldResult::Null);
}

/// ts: a value of the wrong type is uncertain even when confident and present
#[test]
fn value_of_wrong_type_is_uncertain_even_when_confident_and_present() {
    let fields = extract(
        &[("seats", "integer"), ("ships", "date")],
        json!({
            "seats": { "value": "1.2k", "confidence": 0.95 },
            "ships": { "value": "November 3, 2026", "confidence": 0.95 }
        }),
    );
    assert_eq!(status_of(&fields["seats"]), "uncertain");
    assert_eq!(status_of(&fields["ships"]), "uncertain");
    assert_eq!(source_line_of(&fields["ships"]), Some("Version 5.3.1 shipped on November 3, 2026."));
}

/// ts: numbers match the page as written: separators, multipliers and signs
#[test]
fn numbers_match_page_as_written() {
    let fields = extract(
        &[
            ("team", "number"),
            ("seats", "integer"),
            ("patch", "integer"),
            ("not_negative", "number"),
            ("part", "number"),
        ],
        json!({
            "team": { "value": 1299, "confidence": 0.9 },
            "seats": { "value": 1200, "confidence": 0.9 },
            "patch": { "value": 3, "confidence": 0.9 },
            "not_negative": { "value": -20, "confidence": 0.9 },
            "part": { "value": 299, "confidence": 0.9 }
        }),
    );
    assert_eq!(status_of(&fields["team"]), "extracted");
    assert_eq!(source_line_of(&fields["team"]), Some("Team | $1,299 / year | up to 1.2k seats"));
    assert_eq!(status_of(&fields["seats"]), "extracted");
    assert_eq!(status_of(&fields["patch"]), "extracted");
    assert_eq!(status_of(&fields["not_negative"]), "uncertain");
    assert_eq!(status_of(&fields["part"]), "uncertain");
}

/// ts: scaled numbers support only their scaled value, including signs and list items
#[test]
fn scaled_numbers_support_only_their_scaled_value() {
    for (written, value) in [
        ("1.2k", 1200.0),
        ("1.2K", 1200.0),
        ("1.2m", 1_200_000.0),
        ("1.2bn", 1_200_000_000.0),
        ("1.2BN", 1_200_000_000.0),
        ("1.2 thousand", 1200.0),
        ("1.2 MILLION", 1_200_000.0),
        ("-1.2k", -1200.0),
    ] {
        let coefficient = if value < 0.0 { -1.2 } else { 1.2 };
        let fields = extract_on(
            &[("correct", "number"), ("wrong", "number"), ("list", "list.number")],
            json!({
                "correct": { "value": value, "confidence": 0.99 },
                "wrong": { "value": coefficient, "confidence": 0.99 },
                "list": { "value": [coefficient], "confidence": 0.99 }
            }),
            &format!("Seats: {written}"),
        );
        assert_eq!(status_of(&fields["correct"]), "extracted", "{written}");
        assert_eq!(
            fields["wrong"],
            FieldResult::Uncertain {
                guess: Value::from(coefficient),
                confidence: Some(0.99),
                source_line: None,
                not_found: true
            },
            "{written}"
        );
        assert_eq!(status_of(&fields["list"]), "uncertain", "{written}");
    }
    let fields = extract_on(
        &[("price", "number")],
        json!({ "price": { "value": 1.2, "confidence": 0.99 } }),
        "Seats: 1.2k\nActual price: $1.20",
    );
    assert_eq!(source_line_of(&fields["price"]), Some("Actual price: $1.20"));
    let unit = extract_on(
        &[("distance", "number"), ("raw", "number")],
        json!({ "distance": { "value": 1200, "confidence": 0.99 }, "raw": { "value": 1.2, "confidence": 0.99 } }),
        "Cable: 1.2km",
    );
    assert_eq!(status_of(&unit["distance"]), "uncertain");
    assert_eq!(status_of(&unit["raw"]), "extracted");
}

/// ts: text citations include the complete match across line endings and normalized characters
#[test]
fn text_citations_include_complete_match_across_line_endings_and_normalized_chars() {
    for separator in ["\n", "\r\n", "\n\n", "\n \t\n"] {
        let fields = extract_on(
            &[("destination", "text"), ("destinations", "list")],
            json!({
                "destination": { "value": "New York", "confidence": 0.99 },
                "destinations": { "value": ["New York", "Paris"], "confidence": 0.99 }
            }),
            &format!("Shipping destination: New{separator}York\nParis"),
        );
        assert_eq!(status_of(&fields["destination"]), "extracted");
        assert_eq!(source_line_of(&fields["destination"]), Some("Shipping destination: New York"));
        assert_eq!(status_of(&fields["destinations"]), "extracted");
        let dest_src = source_line_of(&fields["destinations"]).unwrap();
        assert!(dest_src.contains("New York") && dest_src.contains("Paris"));
        assert!(!dest_src.contains("  ") && !dest_src.contains('\n') && !dest_src.contains('\r'));
    }
    let fields = extract_on(
        &[("name", "text"), ("emoji", "text")],
        json!({
            "name": { "value": "Café", "confidence": 0.99 },
            "emoji": { "value": "Ready 😀", "confidence": 0.99 }
        }),
        "Name: Cafe\u{0301}\nStatus: Ready\n😀",
    );
    assert_eq!(source_line_of(&fields["name"]), Some("Name: Cafe\u{0301}"));
    assert_eq!(source_line_of(&fields["emoji"]), Some("Status: Ready 😀"));
}

/// ts: a bounded citation must retain all supporting text or leave the value uncertain
#[test]
fn bounded_citation_must_retain_all_supporting_text_or_leave_uncertain() {
    let value = format!("{} {}", "a".repeat(100), "b".repeat(100));
    let page = format!(
        "{}\n{}\n{}\n{} New\nYork {}",
        "a".repeat(100),
        "b".repeat(100),
        "c".repeat(200),
        "x".repeat(250),
        "y".repeat(250)
    );
    let fields = extract_on(
        &[("whole", "text"), ("list", "list"), ("exact_limit", "text"), ("window", "text")],
        json!({
            "whole": { "value": value, "confidence": 0.99 },
            "list": { "value": ["a".repeat(100), "b".repeat(100)], "confidence": 0.99 },
            "exact_limit": { "value": "c".repeat(200), "confidence": 0.99 },
            "window": { "value": "New York", "confidence": 0.99 }
        }),
        &page,
    );
    for name in ["whole", "list"] {
        match &fields[name] {
            FieldResult::Uncertain { source_line, not_found, .. } => {
                assert_eq!(*source_line, None, "{name}");
                assert!(!*not_found, "{name}: value exists but cannot be fully cited");
            }
            other => panic!("expected uncertain for {name}, got {other:?}"),
        }
    }
    assert_eq!(status_of(&fields["exact_limit"]), "extracted");
    assert_eq!(source_line_of(&fields["exact_limit"]), Some("c".repeat(200).as_str()));
    assert_eq!(status_of(&fields["window"]), "extracted");
    let win = source_line_of(&fields["window"]).unwrap();
    assert!(win.contains("New York"));
    assert!(win.chars().count() <= 200);

    let distant = extract_on(
        &[("launch", "datetime")],
        json!({ "launch": { "value": "2026-11-03T09:00Z", "confidence": 0.99 } }),
        &format!("Launch: November 3, 2026 {}at 09:00 UTC", "filler ".repeat(40)),
    );
    assert_eq!(status_of(&distant["launch"]), "uncertain");
    assert_eq!(source_line_of(&distant["launch"]), None);

    let combining = extract_on(
        &[("name", "text")],
        json!({ "name": { "value": format!("{}é", "a".repeat(197)), "confidence": 0.99 } }),
        &format!("{}{}e\u{0301}", "prefix ".repeat(10), "a".repeat(197)),
    );
    assert_eq!(status_of(&combining["name"]), "extracted");
    assert_eq!(source_line_of(&combining["name"]), Some(format!("…{}e\u{0301}", "a".repeat(197)).as_str()));
}

/// ts: complete astral-character support uses the recap's Unicode code-point budget
#[test]
fn complete_astral_character_support_uses_recaps_codepoint_budget() {
    let cases = [
        ("😀".repeat(101), "😀".repeat(101), "😀".repeat(101)),
        ("😀".repeat(200), "😀".repeat(200), "😀".repeat(200)),
        (
            format!("{}\r\n\r\n{}", "😀".repeat(50), "😀".repeat(51)),
            format!("{} {}", "😀".repeat(50), "😀".repeat(51)),
            format!("{} {}", "😀".repeat(50), "😀".repeat(51)),
        ),
    ];
    for (page, value, source) in cases {
        let specs = parse_web_extract_fields(Some(&fields_map(&[("symbols", "text")]))).unwrap();
        let model = ScriptedModel::new(json!({ "symbols": { "value": value, "confidence": 0.99 } }), 200_000, false);
        let PageExtraction::Fields { fields, .. } =
            extract_web_page_fields(&page, &specs, &model, "2026-10-26", &|| false).unwrap()
        else {
            panic!("expected fields");
        };
        assert_eq!(status_of(&fields[0].1), "extracted");
        assert_eq!(source_line_of(&fields[0].1), Some(source.as_str()));
        let recap = build_web_extract_recap("https://example.com", false, None, &fields).unwrap();
        assert!(parse_web_extract_recap(&recap).is_some());
        let recap_src =
            recap.get("fields").unwrap().as_array().unwrap()[0].get("sourceLine").unwrap().as_str().unwrap();
        assert_eq!(recap_src, source);
    }
}

/// ts: astral citation windows count omission markers and translate raw UTF-16 offsets
#[test]
fn astral_citation_windows_count_omission_markers_and_translate_offsets() {
    let cases = [
        (format!("xxx{}yyy", "😀".repeat(198)), "😀".repeat(198), format!("…{}…", "😀".repeat(198))),
        (format!("xxx{}", "😀".repeat(199)), "😀".repeat(199), format!("…{}", "😀".repeat(199))),
        (format!("{}yyy", "😀".repeat(199)), "😀".repeat(199), format!("{}…", "😀".repeat(199))),
    ];
    for (page, value, expected_source) in cases {
        let fields =
            extract_on(&[("symbols", "text")], json!({ "symbols": { "value": value, "confidence": 0.99 } }), &page);
        assert_eq!(status_of(&fields["symbols"]), "extracted");
        assert_eq!(source_line_of(&fields["symbols"]), Some(expected_source.as_str()));
        assert_eq!(source_line_of(&fields["symbols"]).unwrap().chars().count(), 200);
    }
    let value = "A😀".repeat(50);
    let page = format!("{}START {value} END{}", "🪶".repeat(120), "🪶".repeat(120));
    let specs = parse_web_extract_fields(Some(&fields_map(&[("symbols", "text")]))).unwrap();
    let model = ScriptedModel::new(json!({ "symbols": { "value": value, "confidence": 0.99 } }), 200_000, false);
    let PageExtraction::Fields { fields, .. } =
        extract_web_page_fields(&page, &specs, &model, "2026-10-26", &|| false).unwrap()
    else {
        panic!("expected fields");
    };
    assert_eq!(status_of(&fields[0].1), "extracted");
    let source = source_line_of(&fields[0].1).unwrap();
    assert!(source.contains(&value));
    assert!(source.starts_with('…') && source.ends_with('…'));
    assert!(source.chars().count() <= 200);
    assert!(build_web_extract_recap("https://example.com", false, None, &fields).is_some());
}

/// ts: actual code-point overflow stays uncertain even when glyphs look shorter
#[test]
fn actual_codepoint_overflow_stays_uncertain_even_when_glyphs_look_shorter() {
    let cases = [
        ("😀".repeat(201), "😀".repeat(201)),
        (format!("xxx{}yyy", "😀".repeat(199)), "😀".repeat(199)),
        (format!("{}\n{}", "😀".repeat(100), "😀".repeat(100)), format!("{} {}", "😀".repeat(100), "😀".repeat(100))),
        ("e\u{0301}".repeat(101), "é".repeat(101)),
    ];
    for (page, value) in cases {
        let fields =
            extract_on(&[("symbols", "text")], json!({ "symbols": { "value": value, "confidence": 0.99 } }), &page);
        assert_eq!(
            fields["symbols"],
            FieldResult::Uncertain {
                guess: Value::from(value),
                confidence: Some(0.99),
                source_line: None,
                not_found: false
            }
        );
    }
}

/// ts: dates, times and datetimes match the forms pages write them in
#[test]
fn dates_times_and_datetimes_match_page_forms() {
    let fields = extract(
        &[("ships", "date"), ("opens", "time"), ("closes", "time"), ("launch", "datetime"), ("wrong_day", "date")],
        json!({
            "ships": { "value": "2026-11-03", "confidence": 0.9 },
            "opens": { "value": "09:30", "confidence": 0.9 },
            "closes": { "value": "17:00", "confidence": 0.9 },
            "launch": { "value": "2026-11-12T18:00", "confidence": 0.9 },
            "wrong_day": { "value": "2026-11-13", "confidence": 0.9 }
        }),
    );
    assert_eq!(status_of(&fields["ships"]), "extracted");
    assert_eq!(source_line_of(&fields["ships"]), Some("Version 5.3.1 shipped on November 3, 2026."));
    assert_eq!(status_of(&fields["opens"]), "extracted");
    assert_eq!(source_line_of(&fields["opens"]), Some("Support hours: 9:30 am to 5 pm, Monday to Friday."));
    assert_eq!(status_of(&fields["closes"]), "extracted");
    assert_eq!(status_of(&fields["launch"]), "extracted");
    assert_eq!(source_line_of(&fields["launch"]), Some("Launch event: 2026-11-12 at 18:00."));
    assert_eq!(status_of(&fields["wrong_day"]), "uncertain");
}

/// ts: a datetime is extracted only when its date, time and offset share one line
#[test]
fn datetime_is_extracted_only_when_date_time_and_offset_share_one_line() {
    let page = "\
Launch: November 3, 2026 at 09:00.
Support closes at 17:00.
Keynote: 2026-11-04 09:00 UTC
Tokyo meetup: 5 Nov 2026, 18:30 (UTC+9)
Adelaide meetup: 6 Nov 2026, 18:30 (UTC+9:30)";
    let fields = extract_on(
        &[
            ("launch", "datetime"),
            ("mixed_lines", "datetime"),
            ("unstated_offset", "datetime"),
            ("keynote", "datetime"),
            ("wrong_offset", "datetime"),
            ("tokyo", "datetime"),
            ("fraction", "datetime"),
            ("adelaide", "datetime"),
            ("whole_hour_prefix", "datetime"),
        ],
        json!({
            "launch": { "value": "2026-11-03T09:00", "confidence": 0.95 },
            "mixed_lines": { "value": "2026-11-03T17:00", "confidence": 0.95 },
            "unstated_offset": { "value": "2026-11-03T09:00+09:00", "confidence": 0.95 },
            "keynote": { "value": "2026-11-04T09:00Z", "confidence": 0.95 },
            "wrong_offset": { "value": "2026-11-04T09:00+09:00", "confidence": 0.95 },
            "tokyo": { "value": "2026-11-05T18:30+09:00", "confidence": 0.95 },
            "fraction": { "value": "2026-11-04T09:00:00.250Z", "confidence": 0.95 },
            "adelaide": { "value": "2026-11-06T18:30+09:30", "confidence": 0.95 },
            "whole_hour_prefix": { "value": "2026-11-06T18:30+09:00", "confidence": 0.95 }
        }),
        page,
    );
    assert_eq!(source_line_of(&fields["launch"]), Some("Launch: November 3, 2026 at 09:00."));
    assert_eq!(source_line_of(&fields["keynote"]), Some("Keynote: 2026-11-04 09:00 UTC"));
    assert_eq!(source_line_of(&fields["tokyo"]), Some("Tokyo meetup: 5 Nov 2026, 18:30 (UTC+9)"));
    assert_eq!(source_line_of(&fields["adelaide"]), Some("Adelaide meetup: 6 Nov 2026, 18:30 (UTC+9:30)"));
    for name in ["mixed_lines", "unstated_offset", "wrong_offset", "fraction", "whole_hour_prefix"] {
        assert_eq!(status_of(&fields[name]), "uncertain", "{name}");
    }
}

/// ts: a duration is extracted only when the page's amount and unit give the value in the requested unit
#[test]
fn duration_is_extracted_only_when_amount_and_unit_match_requested_unit() {
    let page = "\
We have 14 offices.
The trial lasts 2 weeks.
Sessions time out after 1 hour 30 minutes.
Plans renew every 2 years.";
    let fields = extract_on(
        &[
            ("trial_days", "duration.days"),
            ("trial_weeks", "duration.weeks"),
            ("wrong_unit", "duration.days"),
            ("session", "duration"),
            ("session_hour_only", "duration"),
            ("session_minutes_only", "duration"),
            ("renewal_months", "duration.months"),
            ("renewal_days", "duration.days"),
        ],
        json!({
            "trial_days": { "value": 14, "confidence": 0.95 },
            "trial_weeks": { "value": 2, "confidence": 0.95 },
            "wrong_unit": { "value": 2, "confidence": 0.95 },
            "session": { "value": 5400, "confidence": 0.95 },
            "session_hour_only": { "value": 3600, "confidence": 0.95 },
            "session_minutes_only": { "value": 1800, "confidence": 0.95 },
            "renewal_months": { "value": 24, "confidence": 0.95 },
            "renewal_days": { "value": 730, "confidence": 0.95 }
        }),
        page,
    );
    assert_eq!(status_of(&fields["trial_days"]), "extracted");
    assert_eq!(source_line_of(&fields["trial_days"]), Some("The trial lasts 2 weeks."));
    assert_eq!(status_of(&fields["trial_weeks"]), "extracted");
    assert_eq!(status_of(&fields["session"]), "extracted");
    assert_eq!(source_line_of(&fields["session"]), Some("Sessions time out after 1 hour 30 minutes."));
    assert_eq!(status_of(&fields["renewal_months"]), "extracted");
    for name in ["wrong_unit", "renewal_days", "session_hour_only", "session_minutes_only"] {
        assert_eq!(status_of(&fields[name]), "uncertain", "{name}");
    }

    let plans = extract_on(
        &[("middle", "duration.days"), ("summed", "duration.days")],
        json!({ "middle": { "value": 14, "confidence": 0.95 }, "summed": { "value": 21, "confidence": 0.95 } }),
        "Passes come in 7 days, 14 days and 30 days.",
    );
    assert_eq!(status_of(&plans["middle"]), "extracted");
    assert_eq!(status_of(&plans["summed"]), "uncertain");

    let bare = extract_on(
        &[("team_days", "duration.days")],
        json!({ "team_days": { "value": 14, "confidence": 0.95 } }),
        "We have 14 offices.",
    );
    assert_eq!(status_of(&bare["team_days"]), "uncertain");
}

/// ts: a list is extracted only when every item is on the page
#[test]
fn list_is_extracted_only_when_every_item_is_on_page() {
    let fields = extract(
        &[("countries", "list"), ("more_countries", "list")],
        json!({
            "countries": { "value": ["Germany", "Japan", "Brazil"], "confidence": 0.9 },
            "more_countries": { "value": ["Germany", "France"], "confidence": 0.9 }
        }),
    );
    assert_eq!(status_of(&fields["countries"]), "extracted");
    assert_eq!(source_line_of(&fields["countries"]), Some("Available in Germany, Japan and Brazil."));
    assert!(matches!(fields["more_countries"], FieldResult::Uncertain { not_found: true, .. }));
}

/// ts: text matches whole words, ignoring case, curly quotes and emphasis
#[test]
fn text_matches_whole_words_ignoring_case_curly_quotes_and_emphasis() {
    let page = "The plan is called **“Pro Plus”**.\nRefunds within 30 days.";
    let fields = extract_on(
        &[("name", "text"), ("fragment", "text")],
        json!({
            "name": { "value": "\"pro plus\"", "confidence": 0.9 },
            "fragment": { "value": "Ref", "confidence": 0.9 }
        }),
        page,
    );
    assert_eq!(status_of(&fields["name"]), "extracted");
    assert_eq!(status_of(&fields["fragment"]), "uncertain");
}

/// ts: the model gets the parsed fields, a local reference date, and at most its page budget
#[test]
fn model_gets_parsed_fields_reference_date_and_page_budget() {
    let model = ScriptedModel::new(json!({ "price": { "value": 20, "confidence": 0.9 } }), 40, false);
    let specs = parse_web_extract_fields(Some(&fields_map(&[("price", "number: Pro monthly price")]))).unwrap();
    let extraction = extract_web_page_fields(PRICING_PAGE, &specs, &model, "2026-01-05", &|| false).unwrap();
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let req = &requests[0];
    assert_eq!(req.page, &PRICING_PAGE[..40]);
    assert_eq!(req.reference_date, "2026-01-05");
    assert_eq!(
        Value::Object(req.fields.clone()),
        json!({ "price": { "type": "number", "instructions": "Pro monthly price" } })
    );
    match extraction {
        PageExtraction::Fields { fields, cut } => {
            assert!(cut);
            assert_eq!(status_of(&fields[0].1), "uncertain");
        }
        PageExtraction::Error(e) => panic!("unexpected error: {e:?}"),
    }
}

/// ts: model failures become an error kind; a caller's abort is rethrown
#[test]
fn model_failures_become_error_kind_and_caller_abort_is_rethrown() {
    let specs = parse_web_extract_fields(Some(&fields_map(&[("price", "number")]))).unwrap();
    assert_eq!(
        extract_web_page_fields(
            "x",
            &specs,
            &FailingModel { error: ExtractModelError::Kind(ExtractErrorKind::Quota) },
            "2026-10-26",
            &|| false
        ),
        Ok(PageExtraction::Error(ExtractErrorKind::Quota))
    );
    assert_eq!(
        extract_web_page_fields(
            "x",
            &specs,
            &FailingModel { error: ExtractModelError::Kind(ExtractErrorKind::Unavailable) },
            "2026-10-26",
            &|| false
        ),
        Ok(PageExtraction::Error(ExtractErrorKind::Unavailable))
    );
    assert_eq!(
        extract_web_page_fields(
            "x",
            &specs,
            &ScriptedModel::new(json!({ "price": "20" }), 1_000, false),
            "2026-10-26",
            &|| false
        ),
        Ok(PageExtraction::Error(ExtractErrorKind::InvalidResponse))
    );
    assert_eq!(
        extract_web_page_fields(
            "x",
            &specs,
            &CancellableModel { return_timeout_if_not_cancelled: true },
            "2026-10-26",
            &|| false
        ),
        Ok(PageExtraction::Error(ExtractErrorKind::Timeout))
    );
    let aborted = AtomicBool::new(true);
    assert_eq!(
        extract_web_page_fields(
            "x",
            &specs,
            &CancellableModel { return_timeout_if_not_cancelled: true },
            "2026-10-26",
            &|| aborted.load(Ordering::Relaxed)
        ),
        Err(ExtractCancelled)
    );
}

/// ts: field maps are checked before anything is sent
#[test]
fn field_maps_are_checked_before_anything_is_sent() {
    let parsed = parse_web_extract_fields(Some(&fields_map(&[
        ("a", "integer"),
        ("b", "duration.days: trial"),
        ("c", "list.date"),
        ("d", "datetime"),
    ])))
    .unwrap();
    let by_name: BTreeMap<String, FieldSpec> = parsed.into_iter().collect();
    assert_eq!(by_name["a"], FieldSpec { kind: "number", integer: true, unit: None, items: None, instructions: None });
    assert_eq!(
        by_name["b"],
        FieldSpec {
            kind: "duration",
            integer: false,
            unit: Some("days"),
            items: None,
            instructions: Some("trial".to_owned()),
        }
    );
    assert_eq!(
        by_name["c"],
        FieldSpec { kind: "list", integer: false, unit: None, items: Some("date"), instructions: None }
    );
    assert_eq!(
        by_name["d"],
        FieldSpec { kind: "datetime", integer: false, unit: None, items: None, instructions: None }
    );

    let proto = parse_web_extract_fields(Some(&fields_map(&[("constructor", "text")]))).unwrap();
    assert_eq!(proto.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), vec!["constructor"]);

    let mut seventeen = Object::new();
    for i in 0..17 {
        seventeen.insert(format!("f{i}"), Value::from("text"));
    }
    for bad in [
        Value::Null,
        json!([]),
        json!({}),
        json!({ "bad name": "text" }),
        json!({ "price": 20 }),
        json!({ "price": "money" }),
        json!({ "price": "list.text.extra" }),
        json!({ "price": format!("text: {}", "x".repeat(501)) }),
        Value::Object(seventeen),
    ] {
        assert!(parse_web_extract_fields(Some(&bad)).is_err(), "{bad:?}");
    }
}

/// ts: every field name accepted is one Clairic accepts
#[test]
fn every_field_name_accepted_is_one_clairic_accepts() {
    let clairic = regex::Regex::new("^[A-Za-z_][A-Za-z0-9_.-]{0,63}$").unwrap();
    let accepted = |name: &str| {
        let mut obj = Object::new();
        obj.insert(name, Value::from("text"));
        parse_web_extract_fields(Some(&Value::Object(obj))).is_ok()
    };
    let max_len = "a".repeat(64);
    let too_long = "a".repeat(65);
    for name in ["price", "_private", "Pro_Monthly2", max_len.as_str()] {
        assert!(accepted(name), "{name}");
    }
    for name in [
        "price",
        "_private",
        "1price",
        "9",
        max_len.as_str(),
        too_long.as_str(),
        "has-dash",
        "has.dot",
        "has space",
        "émoji",
        "",
    ] {
        if accepted(name) {
            assert!(clairic.is_match(name), "{name}");
        }
    }
    let err = parse_web_extract_fields(Some(&json!({ "1price": "number" }))).unwrap_err();
    assert!(err.contains("start with a letter or underscore"), "{err}");
}

/// ts: a long source line is cited as a window around the value
#[test]
fn long_source_line_is_cited_as_window_around_value() {
    let line = format!("{} PRICE 42 {}", "a".repeat(300), "b".repeat(300));
    let start = line.find("42").unwrap();
    let cited = cite_line(&line, start, start + 2).unwrap();
    assert!(cited.contains("PRICE 42"));
    assert!(cited.starts_with('…') && cited.ends_with('…'));
    assert!(cited.chars().count() <= 200);
    assert_eq!(cite_line("short   line\twith  spaces", 0, 5), Some("short line with spaces".to_owned()));
}

/// ts: the model-facing text says which values are guesses
#[test]
fn model_facing_text_says_which_values_are_guesses() {
    let extraction = PageExtraction::Fields {
        cut: true,
        fields: vec![
            (
                "price".to_owned(),
                FieldResult::Extracted {
                    value: Value::from(20.0),
                    confidence: 0.97,
                    source_line: "Pro is $20 per month.".to_owned(),
                },
            ),
            (
                "seats".to_owned(),
                FieldResult::Uncertain {
                    guess: Value::from(50.0),
                    confidence: Some(0.4),
                    source_line: None,
                    not_found: true,
                },
            ),
            ("sla".to_owned(), FieldResult::Null),
        ],
    };
    let text = format_web_page_extraction(&extraction);
    assert!(text.lines().any(|l| l == "price: 20 (0.97) from \"Pro is $20 per month.\""));
    assert!(text.lines().any(|l| l == "seats: uncertain (guess 50, 0.40; not found on the page)"));
    assert!(text.lines().any(|l| l == "sla: not on the page"));
    assert!(text.contains("first part of the page"));
    assert!(text.contains("guesses"));
    assert_eq!(
        format_web_page_extraction(&PageExtraction::Error(ExtractErrorKind::Auth)),
        "Extraction failed: the extraction model rejected every saved key."
    );
}
