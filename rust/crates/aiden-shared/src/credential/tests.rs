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
use crate::command_output::redact_command_output_line;
use crate::credential_text::{redact_multiline_credential_blocks, sanitize_credential_text};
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

/// Two lines of the documents hold a setting and a header, and a rule of this app hides all of their value.
const DATA: [&str; 2] = ["`VITE_SECRET=secret2`", "; HttpOnly; Path=/`"];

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
/// hides there what main hides and nothing else.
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
        if name.contains(".test.") {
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
                    main != shown && !DATA.iter().any(|data| main.contains(data) && !shown.contains(data))
                });
                failures
                    .extend(differ.map(|(main, shown)| format!("{name} [{surface}]\n  main {main}\n  here {shown}")));
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}
