//! port-of: main/shared/strict-json.test.ts
//!
//! A Rust `&str` cannot hold a raw lone surrogate, so the one document that does (`"\ud800"`
//! unescaped in the JSON text) is covered by its escaped twin; `is_valid_utf16` still takes the
//! raw units.

use aiden_remote_proto::strict_json::{InvalidJson, StrictJsonScanOptions, is_valid_utf16, scan_strict_json};

fn options() -> StrictJsonScanOptions {
    StrictJsonScanOptions {
        max_depth: 8,
        max_object_keys: 32,
        reject_lone_surrogates: true,
        reject_non_finite_numbers: true,
    }
}

/// ts: isValidJsonString accepts well-formed UTF-16 and rejects unpaired surrogates
#[test]
fn is_valid_json_string_accepts_well_formed_utf_16_and_rejects_unpaired_surrogates() {
    for text in ["", "plain ascii and café", "😀\u{1f680}"] {
        assert!(is_valid_utf16(&text.encode_utf16().collect::<Vec<_>>()), "{text}");
    }
    let prefixed: Vec<u16> = "prefix-".encode_utf16().chain([0xdbff]).collect();
    let invalid: [&[u16]; 5] = [&[0xd800], &[0xdc00], &prefixed, &[0xd800, 0x78], &[0xdc00, 0xd800]];
    for units in invalid {
        assert!(!is_valid_utf16(units), "{units:x?}");
    }
}

/// ts: scanStrictJson accepts RFC 8259 values, escapes, whitespace, and distinct sibling keys
#[test]
fn scan_strict_json_accepts_rfc_8259_values_escapes_whitespace_and_distinct_sibling_keys() {
    for doc in [
        " \t\r\n { \"emptyObj\": {}, \"emptyArr\": [], \"bools\": [true, false, null] } \r\n ",
        r#"{"numbers":[0,-0,42,-42,3.14159,-0.25,1e10,2.5E-4,-9e+3]}"#,
        r#"{"escapes":"\"\\\/\b\f\n\r\t\u0041\ud83d\ude00"}"#,
        r#"{"sameKeyInChildren":{"id":1,"nested":{"id":2}},"sibling":{"id":3}}"#,
        r#"{"__proto__":1,"constructor":2,"hasOwnProperty":3}"#,
    ] {
        assert_eq!(scan_strict_json(doc, options()), Ok(()), "{doc}");
        assert!(aiden_json::parse(doc).is_ok(), "{doc}");
    }
}

/// ts: scanStrictJson rejects literal and escaped duplicate object keys at every depth
#[test]
fn scan_strict_json_rejects_literal_and_escaped_duplicate_object_keys_at_every_depth() {
    for doc in [
        r#"{"a":1,"a":2}"#,
        r#"{"a":1,"\u0061":2}"#,
        r#"{"\u0061":1,"a":2}"#,
        r#"{"\/":1,"/":2}"#,
        r#"{"😀":1,"\ud83d\ude00":2}"#,
        r#"{"outer":[{"nested":{"key":true,"k\u0065y":false}}]}"#,
        r#"{"__proto__":1,"__proto__":2}"#,
    ] {
        assert_eq!(scan_strict_json(doc, options()), Err(InvalidJson), "{doc}");
        let permissive = StrictJsonScanOptions { reject_lone_surrogates: false, ..options() };
        assert_eq!(scan_strict_json(doc, permissive), Err(InvalidJson), "{doc}");
    }
}

/// ts: scanStrictJson enforces maxDepth and cumulative maxObjectKeys boundaries
#[test]
fn scan_strict_json_enforces_max_depth_and_cumulative_max_object_keys_boundaries() {
    let nested = r#"{"a":{"b":[1]}}"#;
    let depth = |max_depth| StrictJsonScanOptions { max_depth, ..options() };
    assert_eq!(scan_strict_json(nested, depth(3)), Ok(()));
    assert_eq!(scan_strict_json(nested, depth(2)), Err(InvalidJson));

    let siblings = r#"[{"a":1,"b":2},{"c":3,"d":4}]"#;
    let keys = |max_object_keys| StrictJsonScanOptions { max_object_keys, ..options() };
    assert_eq!(scan_strict_json(siblings, keys(4)), Ok(()));
    assert_eq!(scan_strict_json(siblings, keys(3)), Err(InvalidJson));
}

/// ts: rejectLoneSurrogates controls lone-surrogate rejection in both keys and string values
#[test]
fn reject_lone_surrogates_controls_lone_surrogate_rejection_in_both_keys_and_string_values() {
    let permissive = StrictJsonScanOptions { reject_lone_surrogates: false, ..options() };
    for doc in [r#"{"value":"\ud800"}"#, r#"{"value":"\udc00"}"#, r#"{"\ud800":1}"#, r#"{"\ud800\u0041":"ok"}"#] {
        assert_eq!(scan_strict_json(doc, options()), Err(InvalidJson), "{doc}");
        assert_eq!(scan_strict_json(doc, permissive), Ok(()), "{doc}");
    }
    // Escaped lone-surrogate duplicate keys still collide when lone surrogates are permitted.
    assert_eq!(scan_strict_json(r#"{"\ud800":1,"\uD800":2}"#, permissive), Err(InvalidJson));
    // Invalid escape syntax in non-decoded string values still fails.
    for malformed in [r#"{"v":"\x41"}"#, r#"{"v":"\u123g"}"#, r#"{"v":"unterminated\"}"#, "{\"v\":\"raw\nnewline\"}"] {
        assert_eq!(scan_strict_json(malformed, permissive), Err(InvalidJson), "{malformed}");
    }
}

/// ts: rejectNonFiniteNumbers toggles IEEE-754 overflow rejection while always rejecting non-JSON tokens
#[test]
fn reject_non_finite_numbers_toggles_ieee_754_overflow_rejection_while_always_rejecting_non_json_tokens() {
    let permissive = StrictJsonScanOptions { reject_non_finite_numbers: false, ..options() };
    for overflow in ["1e400", "-1e400", r#"{"count":1e309}"#] {
        assert_eq!(scan_strict_json(overflow, options()), Err(InvalidJson), "{overflow}");
        assert_eq!(scan_strict_json(overflow, permissive), Ok(()), "{overflow}");
    }
    for token in ["Infinity", "-Infinity", "NaN", "+1", "01", "-01", ".5", "1.", "1e", "1e+", "-"] {
        assert_eq!(scan_strict_json(token, permissive), Err(InvalidJson), "{token}");
    }
}

/// ts: scanStrictJson rejects malformed structure and propagates custom onInvalid errors
#[test]
fn scan_strict_json_rejects_malformed_structure_and_propagates_custom_on_invalid_errors() {
    // The TS callback throws the caller's own error; here the caller maps the typed failure.
    let scan = |doc: &str| scan_strict_json(doc, options()).map_err(|InvalidJson| "caller-defined failure");
    for doc in [
        "",
        "   ",
        r#"{"a":1,}"#,
        "[1,]",
        r#"{"a" 1}"#,
        "{a:1}",
        r#"{"a":1} trailing"#,
        "undefined",
        "'single-quoted'",
        "\0",
    ] {
        assert_eq!(scan(doc), Err("caller-defined failure"), "{doc:?}");
    }
}
