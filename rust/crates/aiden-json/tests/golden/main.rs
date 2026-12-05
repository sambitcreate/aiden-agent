//! Byte goldens for aiden-json against Node: `JSON.parse` + `JSON.stringify` (compact, two
//! spaces, tab), `String(n)`, `n.toFixed(d)` and `Math.round(n)`.
//!
//! The corpus is `rust/parity/fixtures/foundation/json-corpus.json`, written by
//! `rust/tools/ts-fixtures/foundation/json.mjs` (`cargo xtask parity fixtures foundation`, after
//! `npm ci`). Until it exists the test prints `skip:` and passes. Runs in the `golden` profile.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use aiden_json::{
    Value, js_number_to_string, js_round, js_to_fixed, parse, to_string, to_string_indent, to_string_pretty,
};

fn corpus() -> Option<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../parity/fixtures/foundation/json-corpus.json");
    let bytes = std::fs::read(&path).ok()?;
    Some(parse(std::str::from_utf8(&bytes).expect("fixture is UTF-8")).expect("fixture is JSON"))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_else(|| panic!("fixture field `{key}`"))
}

#[test]
fn json_matches_node_byte_for_byte() {
    let Some(corpus) = corpus() else {
        println!("skip: json-corpus.json is missing; run `cargo xtask parity fixtures foundation` after `npm ci`");
        return;
    };
    let documents = corpus.get("documents").and_then(Value::as_array).expect("documents");
    assert!(!documents.is_empty());
    for case in documents {
        let name = text(case, "name");
        let value = parse(text(case, "input")).unwrap_or_else(|e| panic!("{name}: {e}"));
        // Compare through the fixture's own (escaped) JSON so lone surrogates survive.
        assert_eq!(
            Value::from(to_string(&value)),
            case.get("stringify").cloned().expect("stringify"),
            "{name}: compact"
        );
        assert_eq!(
            Value::from(to_string_pretty(&value)),
            case.get("pretty").cloned().expect("pretty"),
            "{name}: pretty"
        );
        assert_eq!(
            Value::from(to_string_indent(&value, "\t")),
            case.get("tabs").cloned().expect("tabs"),
            "{name}: tabs"
        );
    }

    let digits: Vec<usize> = corpus
        .get("fixedDigits")
        .and_then(Value::as_array)
        .expect("fixedDigits")
        .iter()
        .map(|d| d.as_f64().expect("digit") as usize)
        .collect();
    for case in corpus.get("numbers").and_then(Value::as_array).expect("numbers") {
        let input = text(case, "input");
        let n: f64 = input.parse().unwrap_or_else(|_| panic!("number input {input}"));
        assert_eq!(js_number_to_string(n), text(case, "string"), "String({input})");
        let fixed = case.get("fixed").and_then(Value::as_array).expect("fixed");
        for (d, expected) in digits.iter().zip(fixed) {
            assert_eq!(Some(js_to_fixed(n, *d).as_str()), expected.as_str(), "({input}).toFixed({d})");
        }
        let rounded = js_round(n);
        let rounded =
            if rounded == 0.0 && rounded.is_sign_negative() { "-0".to_owned() } else { js_number_to_string(rounded) };
        assert_eq!(rounded, text(case, "round"), "Math.round({input})");
    }
}
