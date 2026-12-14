//! port-of: renderer/shared/web-extract.test.ts

use aiden_json::{Object, Value, json};
use aiden_tools::web_extract::{
    FieldResult, build_web_extract_recap, display_web_extract_value, parse_web_extract_recap,
};
use aiden_web::extract_model::ExtractErrorKind;

fn sample_recap() -> Value {
    json!({
        "version": 1,
        "host": "acme.example",
        "cut": false,
        "fields": [
            {
                "name": "pro_monthly",
                "status": "extracted",
                "value": "20",
                "confidence": 0.97,
                "sourceLine": "Pro is $20 per month."
            },
            {
                "name": "team_yearly",
                "status": "uncertain",
                "value": "1399",
                "confidence": 0.92,
                "notFound": true
            },
            {
                "name": "enterprise",
                "status": "null"
            }
        ]
    })
}

/// ts: the recap keeps names, display values, confidence and source lines, and nothing else
#[test]
fn recap_keeps_names_display_values_confidence_and_source_lines() {
    let fields = vec![
        (
            "pro_monthly".to_owned(),
            FieldResult::Extracted {
                value: Value::from(20.0),
                confidence: 0.97,
                source_line: "Pro is $20 per month.".to_owned(),
            },
        ),
        (
            "team_yearly".to_owned(),
            FieldResult::Uncertain {
                guess: Value::from(1399.0),
                confidence: Some(0.92),
                source_line: None,
                not_found: true,
            },
        ),
        ("enterprise".to_owned(), FieldResult::Null),
    ];
    let recap = build_web_extract_recap("https://acme.example/pricing?token=secret", false, None, &fields).unwrap();
    assert_eq!(recap, sample_recap());
    let serialized = aiden_json::to_string(&recap);
    assert!(!serialized.contains("secret"));
    assert!(!serialized.contains("pricing"));
}

/// ts: long or multi-line values are shown on one bounded line
#[test]
fn long_or_multiline_values_are_shown_on_one_bounded_line() {
    assert_eq!(display_web_extract_value(&Value::from("line one\nline\ttwo")), "line one line two");
    assert_eq!(display_web_extract_value(&json!(["Germany", "Japan"])), "[\"Germany\",\"Japan\"]");
    let long = display_web_extract_value(&Value::from("x".repeat(500)));
    assert_eq!(long.chars().count(), 200);
    assert!(long.ends_with('…'));

    let recap = build_web_extract_recap(
        "https://acme.example",
        false,
        None,
        &[(
            "notes".to_owned(),
            FieldResult::Extracted {
                value: Value::from("y".repeat(500)),
                confidence: 0.9,
                source_line: format!("{}\n", "z".repeat(300)),
            },
        )],
    )
    .unwrap();
    let first = recap.get("fields").unwrap().as_array().unwrap()[0].as_object().unwrap();
    assert!(first.get("value").unwrap().as_str().unwrap().chars().count() <= 200);
    assert!(first.get("sourceLine").unwrap().as_str().unwrap().chars().count() <= 200);
}

/// ts: a failed extraction is a recap with the reason and no fields
#[test]
fn failed_extraction_is_recap_with_reason_and_no_fields() {
    assert_eq!(
        build_web_extract_recap("https://acme.example", false, Some(ExtractErrorKind::Quota), &[]),
        Some(json!({
            "version": 1,
            "host": "acme.example",
            "cut": false,
            "error": "quota",
            "fields": []
        }))
    );
    assert_eq!(build_web_extract_recap("not a url", false, Some(ExtractErrorKind::Quota), &[]), None);
}

/// ts: stored and received recaps are rejected unless every field keeps its promise
#[test]
fn stored_and_received_recaps_are_rejected_unless_every_field_keeps_its_promise() {
    let recap = sample_recap();
    assert_eq!(parse_web_extract_recap(&recap), Some(recap.clone()));

    let with_recap = |patch: &[(&str, Value)]| -> Value {
        let mut obj = recap.as_object().unwrap().clone();
        for (k, v) in patch {
            obj.insert(*k, v.clone());
        }
        Value::Object(obj)
    };
    let with_first_field = |patch: &[(&str, Option<Value>)]| -> Value {
        let mut field = recap.get("fields").unwrap().as_array().unwrap()[0].as_object().unwrap().clone();
        for (k, v) in patch {
            match v {
                Some(val) => {
                    field.insert(*k, val.clone());
                }
                None => {
                    field.remove(k);
                }
            }
        }
        let mut obj = recap.as_object().unwrap().clone();
        obj.insert("fields", Value::Array(vec![Value::Object(field)]));
        Value::Object(obj)
    };

    let seventeen: Vec<Value> = (0..17).map(|i| json!({ "name": format!("f{i}"), "status": "null" })).collect();
    let first_field = recap.get("fields").unwrap().as_array().unwrap()[0].clone();
    let mut null_with_value = Object::new();
    null_with_value.insert("name", Value::from("a"));
    null_with_value.insert("status", Value::from("null"));
    null_with_value.insert("value", Value::from("1"));

    let cases: Vec<(&str, Value)> = vec![
        ("newer version", with_recap(&[("version", Value::from(2))])),
        ("no fields and no error", with_recap(&[("fields", Value::Array(vec![]))])),
        ("fields alongside an error", with_recap(&[("error", Value::from("auth"))])),
        ("unknown error", with_recap(&[("error", Value::from("boom")), ("fields", Value::Array(vec![]))])),
        ("extracted without a source line", with_first_field(&[("sourceLine", None)])),
        ("extracted without confidence", with_first_field(&[("confidence", None)])),
        ("confidence above 1", with_first_field(&[("confidence", Some(Value::from(1.2)))])),
        ("notFound on extracted", with_first_field(&[("notFound", Some(Value::Bool(true)))])),
        ("null with a value", with_recap(&[("fields", Value::Array(vec![Value::Object(null_with_value)]))])),
        ("multi-line source", with_first_field(&[("sourceLine", Some(Value::from("a\nb")))])),
        ("unknown status", with_first_field(&[("status", Some(Value::from("guessed")))])),
        ("bad field name", with_first_field(&[("name", Some(Value::from("has space")))])),
        ("duplicate names", with_recap(&[("fields", Value::Array(vec![first_field.clone(), first_field]))])),
        ("host with a newline", with_recap(&[("host", Value::from("a\nb"))])),
        ("seventeen fields", with_recap(&[("fields", Value::Array(seventeen))])),
    ];
    for (name, candidate) in cases {
        assert_eq!(parse_web_extract_recap(&candidate), None, "{name}");
    }
}
