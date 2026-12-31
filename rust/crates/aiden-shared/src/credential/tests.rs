//! The floor returns what main's functions return, and what the redactors return never shows more.
//!
//! `rust/parity/fixtures/foundation/redaction-floor.json` has main's output for every form of the masking
//! reviews and for names crossed with values. The texts of the repository are the ordinary text.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use aiden_json::Value;
use regex::Regex;

use super::floor;
use super::marks::Tracked;
use super::value::Reader;
use crate::command_output::redact_command_output_line;
use crate::credential_text::{
    redact_multiline_credential_blocks, sanitize_credential_text, sanitize_helper_credential_text,
};
use crate::redaction::{RedactOptions, redact_diagnostic_text};

type Redactor = fn(&str) -> String;

const DIAGNOSTIC: RedactOptions<'static> = RedactOptions {
    placeholder: "[redacted]",
    assignment_placeholder: None,
    authorization_placeholder: None,
    url_placeholder: None,
    preserve_auth_scheme: true,
    redact_urls: true,
    include_registered_secrets: false,
    cut: false,
};

fn tracked(text: &str, step: impl FnOnce(&mut Tracked<'_>)) -> String {
    let mut tracked = Tracked::new(text);
    step(&mut tracked);
    tracked.text().to_owned()
}

fn by_line(text: &str, redact: Redactor) -> String {
    text.split('\n').map(redact).collect::<Vec<_>>().join("\n")
}

/// A surface, the floor alone, and what this app shows there.
const SURFACES: [(&str, Redactor, Redactor); 4] = [
    ("diagnostic", |text| tracked(text, |text| floor::redact_text(text, &DIAGNOSTIC, None)), redact_diagnostic_text),
    (
        "command",
        |text| by_line(text, |line| tracked(line, |line| floor::redact_command_line(line, "[REDACTED]", None))),
        |text| by_line(text, redact_command_output_line),
    ),
    ("helper", |text| tracked(text, floor::sanitize_credential_text), sanitize_credential_text),
    ("blocks", |text| tracked(text, floor::redact_multiline_blocks), redact_multiline_credential_blocks),
];

/// Every text of the fixture with what main shows of it.
fn golden() -> Vec<(String, Value)> {
    let fixture = aiden_testkit::repo_file("rust/parity/fixtures/foundation/redaction-floor.json");
    let fixture = aiden_json::parse(&fixture).unwrap();
    let rows = fixture.get("rows").and_then(Value::as_array).unwrap();
    rows.iter().map(|row| (row.get("text").and_then(Value::as_str).unwrap().to_owned(), row.clone())).collect()
}

/// Whether every part of `ours` that is no mask is shown by main too, in the same order. The quotes around a
/// mask say nothing.
fn shows_no_more(ours: &str, main: &str) -> bool {
    static MASK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)["'`\\]*(?:\[redacted(?: [a-z ]+)?\]+|\[withheld\]|\*{3,})["'`\\]*"#).unwrap()
    });
    let mut from = 0;
    MASK.split(ours).all(|shown| {
        let found = main[from..].find(shown);
        from += found.map_or(0, |at| at + shown.len());
        found.is_some()
    })
}

#[test]
fn the_floor_is_what_main_returns() {
    let mut failures = Vec::new();
    for (text, row) in golden() {
        for (surface, floor, _) in SURFACES {
            let main = row.get(surface).and_then(Value::as_str).unwrap_or(&text);
            let shown = floor(&text);
            if shown != main {
                failures.push(format!("[{surface}] {text:?}\n  main {main:?}\n  here {shown:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn no_redactor_shows_what_main_hides() {
    let mut failures = Vec::new();
    for (text, row) in golden() {
        for (surface, _, redact) in SURFACES {
            let main = row.get(surface).and_then(Value::as_str).unwrap_or(&text);
            let shown = redact(&text);
            if !shows_no_more(&shown, main) {
                failures.push(format!("[{surface}] {text:?}\n  main {main:?}\n  here {shown:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// The filter for a saved run hides the rest of such a line, and both must agree.
#[test]
fn helper_text_hides_the_rest_of_an_environment_line() {
    assert_eq!(sanitize_credential_text("export DB_PASS=ab cd sommer\nhost: a"), "export DB_PASS=[REDACTED]\nhost: a");
    assert_eq!(sanitize_credential_text("DB_PASS=q7Zp0xW3 cd ef GH_PAT=q7Zp0xW3 x"), "DB_PASS=[REDACTED]");
}

/// Only what a helper wrote is read as Markdown: in other text a backslash is one.
#[test]
fn helper_text_is_read_without_the_backslashes_of_markdown() {
    for (text, expected) in [
        // Main hides the rest of the line too.
        (
            "{\\\"a\\\": 1, \\\"page_token\\\": \\\"sommer\\\"}\nhost: a",
            "{\\\"a\\\": 1, \\\"page_token\\\": [REDACTED]\nhost: a",
        ),
        ("page_token\\\": \\\"sommer", "page_token\\\": [REDACTED]"),
        ("api\\_key\\=sommer\nhost: a", "api\\_key\\=[REDACTED]\nhost: a"),
        ("{\\\\\\\"secret\\\\\\\":\\\\\\\"sommer\nhost: a", "{\\\\\\\"secret\\\\\\\":[REDACTED]\nhost: a"),
        ("C:\\Users\\bob and \\*a\\*", "C:\\Users\\bob and \\*a\\*"),
    ] {
        assert_eq!(sanitize_helper_credential_text(text), expected);
        assert_eq!(sanitize_helper_credential_text(expected), expected);
    }
    assert_eq!(sanitize_credential_text("page_token\\\": \\\"sommer"), "page_token\\\": \\\"sommer");
}

/// Every bracket and quote of this text is searched to its end, until the budget of the line is spent.
#[test]
fn a_reader_stops_when_its_budget_is_spent() {
    let text = "token:[\"".repeat(20_000);
    let mut reader = Reader::new(&text, false);
    let starts: Vec<usize> = text.match_indices('[').map(|(at, _)| at).collect();
    assert!(reader.bracket_end(starts[0]).is_none() && reader.is_rich());
    for start in &starts[1..200] {
        reader.bracket_end(*start);
    }
    assert!(!reader.is_rich());
}

/// Two lines of the documents hold a setting and a header, and a rule of this app hides all of their value.
const DATA: [&str; 2] = ["`VITE_SECRET=secret2`", "; HttpOnly; Path=/`"];

/// This document quotes the credentials that main shows and this app hides.
const QUOTES_CREDENTIALS: &str = "docs/plans/rust-rune-port/electron-defects.md";

fn files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, found);
        } else if path
            .extension()
            .is_some_and(|kind| ["css", "html", "json", "md", "rs", "ts", "tsx"].iter().any(|known| kind == *known))
        {
            found.push(path);
        }
    }
}

/// Source code, documents and settings have no credential in them, except for the lines of [`DATA`]. So this app
/// hides there what main hides and nothing else. The two may name the mask itself differently.
#[test]
fn ordinary_files_look_as_they_do_in_main() {
    let mut paths = Vec::new();
    for folder in ["docs", "main/shared", "renderer/shared"] {
        files(&aiden_testkit::repo_root().join(folder), &mut paths);
    }
    assert!(paths.len() > 100);
    let mut failures = Vec::new();
    for path in paths {
        let name = path.to_string_lossy();
        if name.contains(".test.") || path.ends_with(QUOTES_CREDENTIALS) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (surface, floor, redact) in SURFACES {
            let (main, shown) = (floor(&text), redact(&text));
            if !shows_no_more(&shown, &main) {
                failures.push(format!("{name} [{surface}] shows more than main"));
            }
            if shown != main {
                let differ = main.lines().zip(shown.lines()).filter(|(main, shown)| {
                    let same = shows_no_more(shown, main) && shows_no_more(main, shown);
                    !same && !DATA.iter().any(|data| main.contains(data) && !shown.contains(data))
                });
                failures
                    .extend(differ.map(|(main, shown)| format!("{name} [{surface}]\n  main {main}\n  here {shown}")));
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}
