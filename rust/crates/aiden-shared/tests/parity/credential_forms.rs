//! rust-only: the attack table of the masking review (`.orch/reports/impl/review/REV-P1-VISUALS-ATTACK.md`).
//! Main leaks many of these forms (`.orch/ELECTRON-DEFECTS.md`).

use std::sync::{Arc, Mutex};

use aiden_core::{Clock as _, SystemClock};
use aiden_shared::command_output::CommandOutputRedactor;
use aiden_shared::credential_text::sanitize_credential_text;
use aiden_shared::redaction::{
    redact_credential_tokens, redact_diagnostic_text, redact_model_text, redact_untrusted_error, replace_secret_group,
};
use aiden_shared::stderr_diagnostics::StderrDiagnosticFramer;

use super::credential_table::{CREDENTIALS, Case, MASKED, MASKS, NEIGHBOURS, ORDINARY};

/// What the stderr reader hands out, when the text arrives in small pieces.
fn framed(input: &str, max: usize) -> String {
    let records = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&records);
    let mut framer =
        StderrDiagnosticFramer::with_max_buffer_bytes(max, move |record| sink.lock().unwrap().push(record));
    for chunk in input.as_bytes().chunks(7) {
        framer.push_bytes(chunk);
    }
    framer.flush();
    let shown = records.lock().unwrap();
    shown.join("\n")
}

fn commanded(input: &str) -> String {
    let mut redactor = CommandOutputRedactor::new();
    let done = redactor.push(input);
    done + redactor.open_line()
}

fn outputs(input: &str) -> Vec<(&'static str, String)> {
    vec![
        ("diagnostic", redact_diagnostic_text(input)),
        ("model", redact_model_text(input)),
        ("tokens", redact_credential_tokens(input, "[x]")),
        ("stderr", framed(input, 64 * 1024)),
        ("command", commanded(input)),
        ("credential_text", sanitize_credential_text(input)),
    ]
}

/// Whether this surface has no rule for the form of a case.
fn is_exempt(id: &str, surface: &str, input: &str) -> bool {
    match surface {
        // `redactUrls: false` in main: the caller masks URLs itself.
        "tokens" => id.starts_with("url-") || id == "many-urls" || input.contains("&sig="),
        _ => false,
    }
}

fn check(cases: &[Case]) -> Vec<String> {
    let mut failures = Vec::new();
    for (id, input, secrets, keep) in cases {
        for (surface, shown) in outputs(input) {
            let left: Vec<_> = secrets.iter().filter(|part| shown.contains(**part)).collect();
            // `credential_text` masks to the end of the line, as main does, and an `env` line of a command
            // is masked whole: only the shared redactor must keep the rest.
            let shared = matches!(surface, "diagnostic" | "model" | "stderr");
            let lost: Vec<_> = keep.iter().filter(|part| shared && !shown.contains(**part)).collect();
            if !lost.is_empty() || (!left.is_empty() && !is_exempt(id, surface, input)) {
                failures.push(format!("{id} [{surface}] left {left:?} lost {lost:?}: {shown:?}"));
            }
        }
    }
    failures
}

#[test]
fn no_credential_survives_in_a_form_that_an_ordinary_tool_prints() {
    let failures = check(CREDENTIALS);
    assert!(failures.is_empty(), "{} leaks\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn the_lines_around_a_credential_stay() {
    let failures = check(NEIGHBOURS);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn ordinary_text_stays_as_it_is() {
    let mut failures = Vec::new();
    for (id, input) in ORDINARY {
        for (surface, shown) in outputs(input) {
            // `credential_text` is stricter with names, as main is.
            if shown != *input && surface != "credential_text" {
                failures.push(format!("{id} [{surface}] {shown:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // A header's name and a colon in a sentence: what looks like its value goes, the sentence stays.
    for (input, expected) in [
        (
            "Authorization: use scope=read when you call this endpoint, never write",
            "Authorization: [redacted] when you call this endpoint, never write",
        ),
        (
            "Cookie: theme=dark is the default and everybody keeps it",
            "Cookie: [redacted] is the default and everybody keeps it",
        ),
    ] {
        assert_eq!(redact_diagnostic_text(input), expected);
    }
}

/// A text cut at the size limit: what is left of the credential is still a credential.
#[test]
fn a_credential_at_the_cut_is_masked() {
    let mut failures = Vec::new();
    for (id, text, parts) in [
        ("cut-quoted", "{\"password\": \"korrekt pferd9 batterie\"}", ["korrekt", "pferd9"]),
        ("cut-quoted-comma", "{\"password\":\"q7Zp0,xW3vN8 more\"}", ["q7Zp0", "xW3vN8"]),
        ("cut-url", "postgres://app:q7Zp0xW3vN8mT2q7@db.example/x", ["q7Zp0", "xW3vN8"]),
        ("cut-escaped", "{\"b\":\"{\\\"password\\\":\\\"korrekt pferd9 batterie\\\"}\"}", ["korrekt", "pferd9"]),
    ] {
        let end = text.find(parts[1]).unwrap() + parts[1].len();
        for filler in ["", "é"] {
            let head = format!("{filler}error ");
            let whole = format!("{head}{text}");
            let shown = redact_untrusted_error(&whole, head.len() + end);
            if parts.iter().any(|part| shown.contains(part)) {
                failures.push(format!("{id} [untrusted_error] {shown:?}"));
            }
        }
        // The stderr reader cuts a line at its bound.
        let head = format!("{} ", "a".repeat(256));
        let whole = format!("{head}{text}{}", "z".repeat(600));
        let shown = framed(&whole, head.len() + end - 1);
        if parts.iter().any(|part| shown.contains(part)) {
            failures.push(format!("{id} [stderr] ...{:?}", &shown[shown.len().saturating_sub(90)..]));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Hostile syntax next to multi-byte characters, cut at every byte limit.
#[test]
fn no_text_makes_a_redactor_panic() {
    let pieces = [
        "ſecret=",
        "toKen: ",
        "aſecret=x",
        "xſession_id=x",
        "ſet-cookie: a=1; b=é",
        "password: \"é\\",
        "token:\\\"é",
        "\\u文",
        "\\x→",
        "\\0é",
        "\\12é",
        "\\777",
        "\\u{1F600}",
        "\\u{é}",
        "https://é:漢@",
        "://é@",
        "&é=",
        "Bearer é",
        "Authorization: é é=é",
        "\"cookie: é\"",
        "PuTTY-User-Key-File-2:é",
        "-----BEGIN PRIVATE KEY-----é",
        "password: |\n é\n",
        "--password é",
        "--token \"é",
        "ghp_é",
        "eyJ",
        "1//",
        "é",
        "漢字",
        "😀",
        "\u{200b}",
        "\u{2028}",
        "\r",
        "\n",
        "\\",
        "\"",
        "'",
        "`",
        "%F0%9F",
        "%é",
        "&#x1F600;",
        "&amp;",
        "**é**",
        "[é](é)",
        "$é$",
        "=",
        ":",
        "=>",
        "(",
        ")=>",
        "<a é=",
        "0x",
        "\u{1b}[",
        "\u{1b}]é",
        "\t",
    ];
    replace_secret_group("test:hostile-pieces", ["é漢q7Zp/0x&W3%41\\u文\\ab"]);
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |bound: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % u64::try_from(bound).unwrap()).unwrap()
    };
    for _ in 0..3_000 {
        let text: String = (0..=next(7)).map(|_| pieces[next(pieces.len())]).collect();
        let shown = std::panic::catch_unwind(|| {
            assert_eq!(outputs(&text).len(), 6);
            framed(&text.repeat(40), 256);
            for cut in 0..text.len() {
                redact_untrusted_error(&text, cut);
            }
        });
        assert!(shown.is_ok(), "panic on {text:?}");
    }
    replace_secret_group("test:hostile-pieces", std::iter::empty::<&str>());
}

/// A mask is no value: masking it again would make another text of what is saved.
#[test]
fn a_text_that_is_masked_already_stays_as_it_is() {
    let mut changed = Vec::new();
    for (place, mask) in MASKED.iter().flat_map(|place| MASKS.iter().map(move |mask| (place, mask))) {
        let text = place.replace('@', mask);
        for (surface, shown) in [
            ("diagnostic", redact_diagnostic_text(&text)),
            ("stderr", framed(&text, 1 << 16)),
            ("command", commanded(&text)),
            ("credential_text", sanitize_credential_text(&text)),
        ] {
            // Main writes `[REDACTED]` for everything behind a name of its own list.
            let as_main = place.replace("Bearer ", "").replace('@', "[REDACTED]");
            let as_main = surface == "credential_text" && shown == as_main;
            if shown != text && !as_main {
                changed.push(format!("[{surface}] {text:?} {shown:?}"));
            }
        }
    }
    assert!(changed.is_empty(), "{}\n{}", changed.len(), changed.join("\n"));
}

/// Whatever a pipe cuts: the parts of a command's output show what the whole does, also when the name of a
/// credential came in an earlier part than its value.
#[test]
fn command_output_in_pieces_shows_the_same_as_in_one() {
    let mut failures = Vec::new();
    for (id, input, _, _) in CREDENTIALS.iter().chain(NEIGHBOURS) {
        let whole = commanded(input);
        for (at, _) in input.char_indices().skip(1) {
            let mut redactor = CommandOutputRedactor::new();
            let done = redactor.push(&input[..at]);
            let shown = done + &redactor.push(&input[at..]) + redactor.open_line();
            if shown != whole {
                failures.push(format!("{id} at {at}: {shown:?} for {whole:?}"));
                break;
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// A filter that reads its own output changes nothing more.
#[test]
fn a_redacted_text_stays_the_same_when_it_is_redacted_again() {
    let mut failures = Vec::new();
    for (id, input, _, _) in CREDENTIALS.iter().chain(NEIGHBOURS) {
        let surfaces: [(&str, fn(&str) -> String); 3] = [
            ("diagnostic", redact_diagnostic_text),
            ("command", commanded),
            ("credential_text", sanitize_credential_text),
        ];
        for (surface, redact) in surfaces {
            let once = redact(input);
            let twice = redact(&once);
            if once != twice {
                failures.push(format!("{id} [{surface}] {once:?} then {twice:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// Every rule reads a hostile line of any length once.
#[test]
fn hostile_lines_are_redacted_in_linear_time() {
    type Surface = (&'static str, fn(&str) -> usize);
    const SURFACES: [Surface; 5] = [
        // A line that ends is not cut: every place to cut it is another reading.
        ("command", |text| commanded(&format!("{text}\n")).len()),
        ("shared", |text| redact_diagnostic_text(text).len()),
        ("credential_text", |text| sanitize_credential_text(text).len()),
        ("stderr", |text| framed(text, 1 << 24).len()),
        ("cut", |text| redact_untrusted_error(text, text.len() - 1).len()),
    ];
    let clock = SystemClock::new();
    for unit in [
        "password: {",
        "password: [\"a",
        "password: \"a\"\"",
        "password='a'\\''",
        "\\ntoken=",
        "\\\\ntoken: \"",
        "Cookie: a \\r\\n",
        "PGPASSWORD=a,",
        "password: !!a ",
        "password: a b ",
        "Secret Key: ",
        "a-a-a-key: ",
        "name: token, ",
        "name: token value: ",
        "value: a name: ",
        "\"token\",\"a1",
        "('token', ",
        "<token>a",
        "| token | ",
        "setenv token ",
        "a:a@tcp",
        "a:a",
        "password '",
        "login a password ",
        "%3Ftoken%3D",
        "curl -u a:",
        "curl -b 'a=",
        "--token -",
        "https://a:b@h,",
        "&sig=",
        "---- BEGIN SSH2 PRIVATE KEY ----",
        "password: \"\"\"a",
        "credentials: they are all ",
        "password: Some(\"",
        "botToken=[REDACTED] ",
        "token: a(",
        "%3Fa%3D%3F",
        "https:\\/\\/a:b@",
        "credentials: {",
        "\"tokens\": [\"a",
        "tokens: {a: ",
        "password = \"a\" -> ",
        "password = a -> \"",
        "\"DB_PASSWORD=a ",
        "NO_PASSWORD=a,",
        "set token ",
        "token => ",
        "create_token: a",
        "login -p ",
        "curl -su a:",
        "password: <your ",
        "credentials:\n  a: b\n",
        "name: token\n",
        "token: |\n a\n",
        "password: \"a\n",
        "password:\n- a\n",
        "tool --password \\\n",
    ] {
        for (name, run) in SURFACES {
            let time = |bytes: usize| {
                let text = unit.repeat(bytes / unit.len());
                let best = (0..2).map(|_| {
                    let started = clock.monotonic();
                    assert!(run(&text) > 0);
                    clock.monotonic().saturating_sub(started)
                });
                best.min().unwrap()
            };
            let (small, large) = (time(24 * 1024), time(192 * 1024));
            // Eight times the text; quadratic work would take 64 times as long. A busy computer makes a very
            // short time meaningless.
            let small = small.max(std::time::Duration::from_millis(2));
            assert!(large < small * 24, "{unit:?} [{name}]: {small:?} then {large:?}");
        }
    }
}
