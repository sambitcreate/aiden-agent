//! rust-only: the attack table of the masking review (`.orch/reports/impl/review/REV-P1-VISUALS-ATTACK.md`).
//! Main leaks many of these forms (`.orch/ELECTRON-DEFECTS.md`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock as _, SystemClock};
use aiden_json::Value;
use aiden_shared::command_output::CommandOutputRedactor;
use aiden_shared::credential_text::{sanitize_credential_text, sanitize_helper_credential_text};
use aiden_shared::redaction::{
    redact_credential_tokens, redact_diagnostic_text, redact_model_text, redact_untrusted_error, replace_secret_group,
};
use aiden_shared::stderr_diagnostics::StderrDiagnosticFramer;

use super::credential_table::{CREDENTIALS, Case, ESCAPED, MASKED, MASKS, NEIGHBOURS, ORDINARY};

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
        "tokens" if id.starts_with("tool-") => input.contains("://") && input.contains('@'),
        "tokens" => id.starts_with("url-") || id == "many-urls" || input.contains("&sig="),
        _ => false,
    }
}

fn check(cases: &[Case]) -> Vec<String> {
    let fixture = fixture();
    let mut failures = Vec::new();
    for (id, input, secrets, keep) in cases {
        for (surface, shown) in outputs(input) {
            let left: Vec<_> = secrets.iter().filter(|part| shown.contains(**part)).collect();
            // `credential_text` masks to the end of the line, as main does, and an `env` line of a command
            // is masked whole: only the shared redactor must keep the rest.
            let shared = matches!(surface, "diagnostic" | "model" | "stderr");
            let lost: Vec<_> = keep.iter().filter(|part| shared && !shown.contains(**part)).collect();
            // What main hides stays hidden, also when it is no credential.
            let main = if lost.is_empty() { String::new() } else { shown_by_main(&fixture, input, surface) };
            let lost: Vec<_> = lost.into_iter().filter(|part| main.contains(**part)).collect();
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

/// What main shows of a text that is in the table of this file
/// (`rust/tools/ts-fixtures/foundation/redaction-floor.mjs`).
fn shown_by_main(fixture: &Value, input: &str, surface: &str) -> String {
    let rows = fixture.get("rows").and_then(Value::as_array).unwrap();
    let row = rows.iter().find(|row| row.get("text").and_then(Value::as_str) == Some(input));
    let row = row.unwrap_or_else(|| panic!("the fixture has no {input:?}: write it again"));
    let surface = if surface == "model" { "diagnostic" } else { surface };
    row.get(surface).and_then(Value::as_str).unwrap_or(input).to_owned()
}

fn fixture() -> Value {
    aiden_json::parse(&aiden_testkit::repo_file("rust/parity/fixtures/foundation/redaction-floor.json")).unwrap()
}

/// No rule of this app hides a part of a text that is no credential. What main hides there stays hidden.
#[test]
fn ordinary_text_looks_as_it_does_in_main() {
    let fixture = fixture();
    let mut failures = Vec::new();
    for (id, input) in ORDINARY {
        for (surface, name) in
            [("diagnostic", "diagnostic"), ("stderr", "stderr"), ("command", "command"), ("credential_text", "helper")]
        {
            let shown = match surface {
                // An open line hides more until its end has come.
                "command" => commanded(&format!("{input}\n")).trim_end_matches('\n').to_owned(),
                _ => outputs(input).into_iter().find(|(known, _)| *known == surface).unwrap().1,
            };
            let main = shown_by_main(&fixture, input, name);
            let main = if surface == "command" { main.trim_end_matches('\n') } else { &main };
            if shown != main {
                failures.push(format!("{id} [{surface}]\n  main {main:?}\n  here {shown:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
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

/// What main hides in a record of stderr is hidden here too, for every form of the fixture. The other surfaces
/// have the same test beside their rules (`credential/tests.rs`).
#[test]
fn stderr_never_shows_what_main_hides() {
    let mask = regex::Regex::new(r#"(?i)["'`\\]*(?:\[redacted(?: [a-z ]+)?\]+|\*{3,})["'`\\]*"#).unwrap();
    let fixture = fixture();
    let mut failures = Vec::new();
    for row in fixture.get("rows").and_then(Value::as_array).unwrap() {
        let input = row.get("text").and_then(Value::as_str).unwrap();
        let main = row.get("stderr").and_then(Value::as_str).unwrap_or(input);
        let shown = framed(input, 64 * 1024);
        let mut from = 0;
        for part in mask.split(shown.trim_end()) {
            match main[from..].find(part) {
                Some(at) => from += at + part.len(),
                None => {
                    failures.push(format!("{input:?}\n  main {main:?}\n  here {shown:?}"));
                    break;
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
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
        // A program may write a line and its end separately.
        let mut redactor = CommandOutputRedactor::new();
        let mut shown = String::new();
        for line in input.split_inclusive('\n') {
            let text = line.trim_end_matches(['\r', '\n']);
            shown += &(redactor.push(text) + &redactor.push(&line[text.len()..]));
        }
        shown += redactor.open_line();
        if shown != whole {
            failures.push(format!("{id} in lines: {shown:?} for {whole:?}"));
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// JSON inside a string of a helper's report, also when it was cut.
#[test]
fn no_escaped_credential_survives_in_the_text_of_a_helper() {
    for (id, input, secrets, kept) in ESCAPED {
        let shown = sanitize_helper_credential_text(input);
        assert!(!secrets.iter().any(|secret| shown.contains(secret)), "{id}: {shown}");
        assert!(kept.iter().all(|kept| shown.contains(kept)), "{id}: {shown}");
        assert_eq!(sanitize_helper_credential_text(&shown), shown, "{id}");
    }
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

/// Texts that cost a rule most, each one a line or a text that repeats itself.
const HOSTILE: &[&str] = &[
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
    "secret:{secret:{",
    "password:{{",
    "{\"token\":{\"a\":",
    "Cookie:{a:",
    "authorization:[",
    "token:[",
    "cookie:{",
    "secrets:{a:[",
    "password:{a:",
    "\"passwords\":[",
    "credentials: [{\"a\": \"",
    "secret:not set ",
    "secret:`a` ",
    "password: !a ",
    "token:&a ",
    "password: `a",
    "password:<a>",
    "password:<a",
    "token:a<b",
    "\"password=a\"b",
    "password=\\\n",
    "secrets:[a, ",
    "secrets:\n- a\n",
    "token: ${{ a }}",
    "token: str = \"",
    "password: Option<String> = ",
    "token: X = ",
    "password:: ",
    "--password \\\n",
    "password: a,b,",
    "Bearer a ",
    "secret: inherit ",
    "password: ''",
    "password: aaaa",
    "a.page.token=",
    "password: b'a",
    "password=$(",
    "token:|\n a\n",
    "PuTTY-User-Key-File-2: a ",
    "PuTTY-User-Key-File-3: is not supported, ",
    "ssh://a:b@c.d/e@",
    "a:b@c/d@",
    "docker login -p a; ",
    "curl -u a:b | ",
    "{\\\"token\\\": \\\"",
    "{\\\\\\\"token\\\\\\\": \\\\\\\"",
];

/// The starts of tokens, addresses and names, which are read again at every place where one may start.
const STARTS: &[&str] = &[
    "xsk-",
    "xya29.",
    "-eyJ",
    "-eyJabcdefghij.",
    "xAIza-",
    "SG.-",
    "x://a:b/",
    "://a@",
    "xtoken=",
    "-token:\\\"",
    "token \\\\",
    "Cookie:'",
    "\"cookie:a",
    "\"cookie:a=",
    "'authorization:a ",
    "\"Cookie: a;",
    "'Cookie: \"Cookie: ",
    "\"authorization: x ",
    "authorization: x y=",
    "botToken",
    "botToken=>",
    "bot_token_",
    "DB_PASS:",
    "--password ",
    "--a",
    "token: >",
    "xtoken: |",
    "dbPassword: >",
    "PuTTY-User-Key-File-2:",
    "-----BEGIN PGP PRIVATE KEY BLOCK-----",
    "bearer ",
    "a&b",
    "-----BEGIN PRIVATE KEY",
];

type Surface = (&'static str, fn(&str) -> usize);

/// How long `run` takes for 100, 200 and 400 KB of `text`: linear work takes 4 times as long at the end,
/// quadratic work 16 times. Returns whether it is linear.
fn growth(text: &dyn Fn(usize) -> String, run: fn(&str) -> usize) -> (bool, [Duration; 3]) {
    let clock = SystemClock::new();
    let time = |kilobytes: usize| {
        let text = text(kilobytes * 1024);
        let started = clock.monotonic();
        assert!(run(&text) > 0);
        clock.monotonic().saturating_sub(started)
    };
    let mut times = [Duration::ZERO; 3];
    for (index, kilobytes) in [100u32, 200, 400].into_iter().enumerate() {
        // The slowest text takes less than half of it, and one that is far slower would take hours at the end.
        let limit = Duration::from_millis(100) * kilobytes;
        times[index] = time(kilobytes as usize);
        if times[index] > limit {
            times[index] = times[index].min(time(kilobytes as usize));
        }
        if times[index] > limit {
            return (false, times);
        }
    }
    // A busy computer slows one of them down, so a bad result is measured again.
    for _ in 0..3 {
        // A very short time says nothing.
        if times[2] < times[0].max(Duration::from_millis(5)) * 9 {
            return (true, times);
        }
        times = [times[0].max(time(100)), times[1].min(time(200)), times[2].min(time(400))];
    }
    (false, times)
}

/// Every rule reads a hostile text of any length once.
#[test]
fn hostile_texts_are_redacted_in_linear_time() {
    const SURFACES: [Surface; 5] = [
        // A line that ends is not cut: every place to cut it is another reading.
        ("command", |text| commanded(&format!("{text}\n")).len()),
        ("shared", |text| redact_diagnostic_text(text).len()),
        // It reads what the text of helpers has more, and then the same as `sanitize_credential_text`.
        ("credential_text", |text| sanitize_helper_credential_text(text).len()),
        ("stderr", |text| framed(text, 1 << 24).len()),
        ("cut", |text| redact_untrusted_error(text, text.len() - 1).len()),
    ];
    let mut cases: Vec<(String, Surface, Box<dyn Fn(usize) -> String + Sync>)> = Vec::new();
    for unit in HOSTILE.iter().chain(STARTS) {
        for surface in SURFACES {
            cases.push((format!("{unit:?}"), surface, Box::new(|bytes| unit.repeat(bytes / unit.len()))));
        }
    }
    // Many starts that share one long second or third part.
    for unit in STARTS {
        for tail in [".", ".abcdefghij.", ":", "="] {
            let text =
                move |bytes: usize| format!("{}{tail}{}", unit.repeat(bytes / 2 / unit.len()), "a".repeat(bytes / 2));
            cases.push((format!("{unit:?} and {tail:?}"), SURFACES[1], Box::new(text)));
        }
    }
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let measured = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                while let Some((name, (surface, run), text)) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let (linear, times) = growth(text, *run);
                    let line = format!("{name} [{surface}]: {times:?}");
                    if !linear {
                        failures.lock().unwrap().push(line.clone());
                    }
                    measured.lock().unwrap().push((times[2], line));
                }
            });
        }
    });
    let mut measured = measured.into_inner().unwrap();
    measured.sort();
    for (_, line) in measured.iter().rev().take(20) {
        println!("{line}");
    }
    let failures = failures.into_inner().unwrap();
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}
