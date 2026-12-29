//! rust-only: the attack table of the masking review, for the text of helpers
//! (`.orch/reports/impl/review/REV-P1-VISUALS-ATTACK.md`).

use std::sync::Arc;

use aiden_core::{Clock as _, SystemClock};
use aiden_json::Value;
use aiden_shared::redaction::redact_credential_tokens;
use aiden_subagents::event_projector::{
    FinishSubagentRunInput, RegisterSubagentRunInput, SubagentEventProjector, SubagentEventProjectorOptions,
};
use aiden_subagents::safe_text::{
    normalize_subagent_model_text, sanitize_subagent_snapshot_text, sanitize_subagent_text,
    sanitize_subagent_text_and_paths,
};
use aiden_subagents::wire::{SubagentRole, SubagentRunState};

use super::credential_table::{CREDENTIALS, ESCAPED, MASKED, MASKS, NEIGHBOURS, ORDINARY};

#[test]
fn no_credential_survives_in_helper_text() {
    let mut leaks = Vec::new();
    for (id, input, secrets, _) in CREDENTIALS.iter().chain(NEIGHBOURS).chain(ESCAPED) {
        for (surface, shown) in [
            ("helper", sanitize_subagent_text(input)),
            ("other model", redact_credential_tokens(&sanitize_subagent_text_and_paths(input), "[x]")),
            ("snapshot", sanitize_subagent_snapshot_text(input)),
        ] {
            if secrets.iter().any(|part| shown.contains(part)) {
                leaks.push(format!("{id} [{surface}] {shown:?}"));
            }
        }
    }
    assert!(leaks.is_empty(), "{} leaks\n{}", leaks.len(), leaks.join("\n"));
}

/// What main shows of a helper's text, with the text itself
/// (`rust/tools/ts-fixtures/foundation/redaction-floor.mjs`).
fn shown_by_main(field: &str) -> Vec<(String, String)> {
    let fixture = aiden_testkit::repo_file("rust/parity/fixtures/foundation/redaction-floor.json");
    let fixture = aiden_json::parse(&fixture).unwrap();
    let rows = fixture.get("rows").and_then(Value::as_array).unwrap();
    let text = |row: &Value, field: &str| row.get(field).and_then(Value::as_str).map(str::to_owned);
    rows.iter()
        .map(|row| {
            let input = text(row, "text").unwrap();
            let shown = text(row, field).unwrap_or_else(|| input.clone());
            (input, shown)
        })
        .collect()
}

/// Main hides more: paths, and a whole text for one encoded line. What it shows is shown here too. Blanks and
/// the backslashes of an address are written anew.
#[test]
fn ordinary_text_is_not_hidden_where_main_shows_it() {
    // Of a path below the home folder main leaves the `~`.
    let mask = regex::Regex::new(r"~?\[REDACTED[A-Z ]*\]").unwrap();
    let plain = |text: &str| text.replace([' ', '\t', '\n', '\\'], "");
    let rows = shown_by_main("report");
    let mut changed = Vec::new();
    for (id, input) in ORDINARY {
        let main = &rows.iter().find(|(text, _)| text == input).unwrap().1;
        let shown = plain(&sanitize_subagent_text(input));
        let mut from = 0;
        let kept = mask.split(main).map(plain).all(|part| {
            let found = shown[from..].find(&part);
            from += found.map_or(0, |at| at + part.len());
            found.is_some()
        });
        if !kept {
            changed.push(format!("{id}\n  main {main:?}\n  here {shown:?}"));
        }
    }
    assert!(changed.is_empty(), "{}\n{}", changed.len(), changed.join("\n"));
}

/// The parts of the invented credentials of the fixture: where main hides one, this app does.
#[test]
fn no_credential_is_shown_that_main_hides() {
    const PARTS: [&str; 6] = ["q7Zp", "xW3", "vN8", "korrekt", "pferd9", "Ym9i"];
    let mut leaks = Vec::new();
    let surfaces =
        [("report", sanitize_subagent_text as fn(&str) -> String), ("snapshot", sanitize_subagent_snapshot_text)];
    for (surface, filter) in surfaces {
        for (input, main) in shown_by_main(surface) {
            let shown = filter(&input);
            if PARTS.iter().any(|part| shown.contains(part) && !main.contains(part)) {
                leaks.push(format!("[{surface}] {input:?}\n  main {main:?}\n  here {shown:?}"));
            }
        }
    }
    assert!(leaks.is_empty(), "{}\n{}", leaks.len(), leaks.join("\n"));
}

/// Main refuses a saved helper text that its own filter would change once more.
#[test]
fn a_masked_text_stays_as_it_is_in_helper_text() {
    type Filter = fn(&str) -> String;
    const FILTERS: [(&str, Filter); 3] = [
        ("helper", sanitize_subagent_text),
        ("paths", sanitize_subagent_text_and_paths),
        ("snapshot", sanitize_subagent_snapshot_text),
    ];
    let mut changed = Vec::new();
    for (surface, filter) in FILTERS {
        for (place, mask) in MASKED.iter().flat_map(|place| MASKS.iter().map(move |mask| (place, mask))) {
            let once = filter(&place.replace('@', mask));
            let twice = filter(&once);
            // Main writes `[REDACTED]` for everything behind a name of its own list.
            let as_main = place.replace("Bearer ", "").replace('@', "[REDACTED]");
            let kept = once == place.replace('@', mask) || once == as_main;
            if once != twice || (surface != "snapshot" && !kept) {
                changed.push(format!("[{surface}] {place:?} {mask} {once:?} {twice:?}"));
            }
        }
    }
    assert!(changed.is_empty(), "{}\n{}", changed.len(), changed.join("\n"));
    for name in ["PGPASSWORD", "DB_PASS", "SECRET_KEY_BASE"] {
        assert_eq!(
            sanitize_subagent_snapshot_text(&format!("{name}=q7Zp0xW3vN8")),
            format!("{name}=[REDACTED ENVIRONMENT VALUE]")
        );
    }
}

/// An escape or an encoding that hides a credential takes its own line, not the report around it. Main
/// replaces the whole text.
#[test]
fn a_line_that_hides_a_credential_does_not_take_the_report_with_it() {
    let encoded = "T1BFTkFJX0FQSV9LRVk9bWFkZS11cC12YWx1ZQ==";
    for hidden in [encoded, "api\\u005fkey\\x3dmade-up-value-9", "%70assword%3Dmade-up-value-9"] {
        let text = format!("The fix is ready.\n{hidden}\nI changed three files.\nAll tests pass.");
        let expected = "The fix is ready.\n[REDACTED ENCODED TEXT]\nI changed three files.\nAll tests pass.";
        assert_eq!(sanitize_subagent_text(&text), expected);
        assert_eq!(sanitize_subagent_snapshot_text(&text), expected);
        assert_eq!(sanitize_subagent_text(hidden), "[REDACTED ENCODED TEXT]");
    }
    // Wrapped over several lines.
    let wrapped: Vec<&str> = encoded.as_bytes().chunks(8).map(|part| std::str::from_utf8(part).unwrap()).collect();
    let text = format!("The fix is ready.\n{}\nAll tests pass.", wrapped.join("\n"));
    let expected = "The fix is ready.\n[REDACTED ENCODED TEXT]\nAll tests pass.";
    assert_eq!(sanitize_subagent_text(&text), expected);
    assert_eq!(sanitize_subagent_snapshot_text(&text), expected);
    // Main hides the text for a name beside an escape (`renderer/shared/subagent-safe-text.ts:2211`), and with it
    // the source code around the two.
    let code = "token: q7Zp0xW3vN8mT2\nconst key = `${a}\\u0000${b}`;\n  sessionId?: string;\nAll tests pass.";
    assert_eq!(sanitize_subagent_text(code), "[REDACTED ENCODED TEXT]\nAll tests pass.");
}

/// Below any name that ends in `key` main hides a line of its own.
#[test]
fn the_line_below_a_key_is_hidden() {
    for name in ["storageKey", "\"storageKey\"", "**storageKey**", "- partition-key"] {
        let shown = sanitize_subagent_text(&format!("{name}:\n  q7Zp0xW3vN8mT2\nhost: a"));
        assert!(!shown.contains("q7Zp0") && shown.contains("host: a"), "{shown}");
    }
}

/// However many of them a long report holds.
#[test]
fn every_wrapped_encoding_of_a_long_report_is_hidden_alone() {
    let encoded = "T1BFTkFJX0FQSV9LRVk9bWFkZS11cC12YWx1ZQ==";
    let wrapped: Vec<&str> = encoded.as_bytes().chunks(8).map(|part| std::str::from_utf8(part).unwrap()).collect();
    let prose: String = (0..60).map(|line| format!("Step {line} is done and all tests pass.\n")).collect();
    let report = |hidden: &str| format!("{prose}{hidden}\n").repeat(40) + "The end.";
    let (text, expected) = (report(&wrapped.join("\n")), report("[REDACTED ENCODED TEXT]"));
    assert!(text.len() > 80_000);
    assert_eq!(sanitize_subagent_text(&text), expected);
    assert_eq!(sanitize_subagent_snapshot_text(&text), expected);
}

/// The same for control characters: a tab beside a masked name hides the text in main, and here its lines.
#[test]
fn a_tab_beside_a_credential_hides_only_the_credential() {
    let text = "\tpassword := \"q7Zp0 xW3vN8\"\n\tport := 1\nAll tests pass.";
    // `renderer/shared/subagent-safe-text.ts:2218`.
    assert_eq!(sanitize_subagent_text(text), "[REDACTED CONTROL-SPLIT TEXT]\nAll tests pass.");
    let split = "The fix is ready.\npass\u{1}word=made-up-value-9\nAll tests pass.";
    for shown in [sanitize_subagent_text(split), sanitize_subagent_snapshot_text(split)] {
        assert!(!shown.contains("made-up"), "{shown}");
        assert!(shown.starts_with("The fix is ready.\n") && shown.ends_with("\nAll tests pass."), "{shown}");
    }
}

/// `pin` and its like name a secret only before one `:` or `=`, and a PIN is a number.
#[test]
fn a_short_secret_is_not_source_code_or_a_sentence() {
    for text in [
        "let f: std::pin::Pin<Box<dyn Send>> = g();",
        "- **Adaptive library pin:** Keep 1.2.0 until compileSdk 37",
        "Library pin: Keep 1.2.0 until compileSdk 37",
    ] {
        assert_eq!(sanitize_subagent_text(text), text);
    }
    for (text, expected) in [
        ("PIN=4821", "PIN=[REDACTED]"),
        ("**PIN:** 482193 is sent", "**PIN:** [REDACTED] is sent"),
        ("**OTP:** 731905", "**OTP:** [REDACTED]"),
        ("PIN: 4821 is valid for 5 minutes", "PIN: [REDACTED] is valid for 5 minutes"),
    ] {
        assert_eq!(sanitize_subagent_text(text), expected);
    }
}

/// An operating system command without an end (`ESC ]`) is searched for its end only up to the next escape.
#[test]
fn escape_sequences_are_removed_in_linear_time() {
    let clock = SystemClock::new();
    let time = |bytes: usize| {
        let text = "\u{1b}]\u{1b}[m".repeat(bytes / 5);
        let best = (0..3).map(|_| {
            let started = clock.monotonic();
            normalize_subagent_model_text(&text);
            clock.monotonic().saturating_sub(started)
        });
        best.min().unwrap()
    };
    let (small, large) = (time(20_000), time(160_000));
    // Eight times the text; quadratic work would take 64 times as long.
    assert!(large < small * 24, "{small:?} then {large:?}");
    assert_eq!(normalize_subagent_model_text("a\u{1b}]0;title\u{7}b\u{1b}]0;title\u{1b}\\c"), "abc");
}

/// A report is read several times, by every filter, and still only as long as it is.
#[test]
fn hostile_reports_are_redacted_in_linear_time() {
    let clock = SystemClock::new();
    let time = |(unit, filter): (&str, fn(&str) -> String), kilobytes: usize| {
        let text = unit.repeat(kilobytes * 1024 / unit.len());
        let started = clock.monotonic();
        assert!(!filter(&text).is_empty());
        clock.monotonic().saturating_sub(started)
    };
    std::thread::scope(|scope| {
        let report =
            ["secret:not set ", "secret:`a` ", "secret:{secret:{", "\"passwords\":[", "password: {", "token: >"]
                .map(|unit| (unit, sanitize_subagent_text as fn(&str) -> String));
        let saved = [
            r#"{\"otp\":\"a"#,
            r"\\\otp\: ",
            r"otp: |\n  a",
            "`otp`: a\n",
            r"\`otp\`:\n",
            "Private-MAC: ab",
            "NOTE:",
            "  NOTE:\n",
        ]
        .map(|unit| (unit, sanitize_subagent_snapshot_text as fn(&str) -> String));
        for unit in report.into_iter().chain(saved) {
            scope.spawn(move || {
                let mut times = [100, 200, 400].map(|kilobytes| time(unit, kilobytes));
                // Quadratic work takes 16 times as long for four times the text. A busy computer slows one of them.
                if times[2] > times[0] * 9 {
                    times = [times[0].max(time(unit, 100)), times[1], times[2].min(time(unit, 400))];
                }
                println!("{:?}: {times:?}", unit.0);
                assert!(times[2] <= times[0] * 9, "{:?}: {times:?}", unit.0);
            });
        }
    });
}

/// Main reads the text without the backslashes of Markdown (subagent-safe-text.ts, normalizeMarkdownEscapes).
#[test]
fn projector_saves_no_named_value_of_escaped_json() {
    let key = "0x4c0883a69102937d6231471b5dbb6204fe512961708279";
    let deep = r#"\\\""#;
    let cases = [
        (r#"Response body: {\"recovery_codes\":\"q7Zp0-xW3vN\"}"#.to_owned(), "q7Zp0"),
        (format!(r#"The log line is {{\"wallet_key\":\"{key}\"}}"#), "0x4c08"),
        (r#"The tool returned {\"dbPassword\": \"letmein (truncated)"#.to_owned(), "letmein"),
        (format!(r#"{{"yaml":"private_key:\n  {key}\nuser: bob"}}"#), "0x4c08"),
        (format!(r#"{{"yaml":"signature: |\n  {key}\nuser: bob"}}"#), "0x4c08"),
        (r#"{"yaml":"STORAGE_KEY:\n  letmein\nuser: bob"}"#.to_owned(), "letmein"),
        ("`service_role_key`: q7Zp0xW3vN8mT2".to_owned(), "q7Zp0"),
        (r#"{\"otp\":[\"letmein\",\"sommer\"]}"#.to_owned(), "sommer"),
        (format!("body: {{{deep}ssh_key{deep}:{deep}letmein{deep}}}"), "letmein"),
        (r"\*\*anon\_key\*\*: letmein".to_owned(), "letmein"),
        (r#"{\"dbPassword\": \"a\\\"letmein"#.to_owned(), "letmein"),
        (r"The setting is dbPassword\=ab{c} letmein".to_owned(), "letmein"),
        ("TOKEN_TTL = |\n  sommer\n\n  letmein".to_owned(), "letmein"),
    ];
    for (text, secret) in cases {
        let proj = SubagentEventProjector::new(SubagentEventProjectorOptions {
            generation_id: "gen-esc".to_owned(),
            chat_id: "chat-esc".to_owned(),
            workspace_id: "ws-esc".to_owned(),
            persist: None,
            publish: None,
            publish_context_usage: None,
            now: Some(Arc::new(|| 50)),
        });
        proj.register(RegisterSubagentRunInput {
            run_id: "run-esc".to_owned(),
            group_id: "gen-esc:group-1".to_owned(),
            generation_id: "gen-esc".to_owned(),
            child_id: "child-run-esc".to_owned(),
            chat_id: "chat-esc".to_owned(),
            workspace_id: "ws-esc".to_owned(),
            role: SubagentRole::Reviewer,
            label: "Read the log".to_owned(),
            task: "Read it".to_owned(),
            model_id: "model-esc".to_owned(),
            model_selection_source: None,
            context_window: None,
        })
        .unwrap();
        proj.record_text_delta("run-esc", &text);
        proj.finish(FinishSubagentRunInput {
            run_id: "run-esc".to_owned(),
            state: SubagentRunState::Completed,
            report: Some(format!("All tests pass.\n\n{text}\n\nNothing \\*else\\* was found.")),
            error: None,
            warnings: Vec::new(),
            turns: None,
            tools: None,
            tokens: None,
            report_truncated: false,
        });
        let saved = serde_json::to_string(&proj.snapshots()[0]).unwrap();
        assert!(!saved.contains(secret), "{text} became {saved}");
        // Only the line with the secret changes.
        assert!(saved.contains("All tests pass.") && saved.contains(r"Nothing \\*else\\* was found."), "{saved}");
    }
}
