//! rust-only: the cases of `main/shared/command-output-redaction.test.ts` as of main #1157.
//!
//! port-of: main/shared/command-output-redaction.test.ts

use aiden_core::{Clock as _, SystemClock};
use aiden_shared::command_output::{CommandOutputRedactor, MAX_OPEN_LINE_CHARS, REDACTED, redact_command_output_line};
use aiden_shared::redaction::redact_credential_text;

/// What a reader shows after these pieces: the finished lines, then the open one.
fn run_stream(chunks: &[&str]) -> String {
    let mut redactor = CommandOutputRedactor::new();
    let mut out = String::new();
    for chunk in chunks {
        out.push_str(&redactor.push(chunk));
    }
    out + redactor.open_line()
}

/// ts: redactCommandOutputLine redacts env vars, dotenv secrets, headers, bare tokens, and URL credentials
#[test]
fn a_line_loses_env_vars_dotenv_secrets_headers_bare_tokens_and_url_credentials() {
    let lines = [
        "OPENAI_API_KEY=sk-proj-AAAAAAAAAAAAAAAAAAAA",
        "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        "DB_PASSWORD=hunter2-super-secret",
        "export CLIENT_SECRET=\"top-secret-client-value\"",
        "DATABASE_URL=postgres://admin:pa55word@db.internal:5432/prod",
        "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36",
        "curl https://alice:secretpass@api.example.com/v1?token=tok123&page=2",
        "token leaked directly: ghp_1234567890abcdef123456",
    ];
    let redacted = lines.map(redact_command_output_line).join("\n");
    for forbidden in [
        "sk-proj-AAAAAAAAAAAAAAAAAAAA",
        "wJalrXUtnFEMI",
        "hunter2-super-secret",
        "top-secret-client-value",
        "pa55word",
        "SflKxwRJSMeKKF2QT4fwpMeJf36",
        "secretpass",
        "tok123",
        "ghp_1234567890abcdef123456",
    ] {
        assert!(!redacted.contains(forbidden), "leaked secret fragment: {forbidden}\n{redacted}");
    }
    assert!(redacted.contains("OPENAI_API_KEY=[REDACTED]"), "{redacted}");
    assert!(redacted.contains("DB_PASSWORD=[REDACTED]"), "{redacted}");
    assert!(redacted.contains("https://***@api.example.com/v1?token=***&page=2"), "{redacted}");
    // Idempotent on already-redacted output.
    assert_eq!(redact_command_output_line(&redacted), redacted);
}

/// ts: redactCommandOutputLine preserves ordinary non-secret command output
#[test]
fn an_ordinary_line_is_unchanged() {
    for line in [
        "PATH=/usr/local/bin:/usr/bin:/bin",
        "NODE_ENV=development",
        "PASS main/services/command-output-hub.test.ts (12ms)",
        "Token budget exceeded; retry with a smaller prompt.",
        "The password field is required.",
    ] {
        assert_eq!(redact_command_output_line(line), line);
    }
}

/// ts: CommandOutputRedactor redacts multiline PEM blocks even when split across arbitrary chunks or unclosed
#[test]
fn a_private_key_is_masked_in_any_pieces_and_without_its_end() {
    let split = run_stream(&[
        "before\n-----BEGIN OPENSSH ",
        "PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n",
        "MIIEpAIBAAKCAQEAsecretBodyLine2\n",
        "-----END OPENSSH ",
        "PRIVATE KEY-----\nafter\n",
    ]);
    assert_eq!(split, "before\n[REDACTED PRIVATE KEY]\nafter\n");

    // A second key behind the first one, on the line that ends it.
    let pair =
        "-----BEGIN PRIVATE KEY-----\nMIIEow\n-----END PRIVATE KEY----- between -----BEGIN PRIVATE KEY-----MIIEow";
    let end = "\nMIIEow\n-----END PRIVATE KEY-----\nafter\n";
    let shown = "[REDACTED PRIVATE KEY]\n between [REDACTED PRIVATE KEY]\nafter\n";
    assert_eq!(run_stream(&[pair, end]), shown);
    assert_eq!(run_stream(&[&(pair.to_owned() + end)]), shown);

    let unclosed = run_stream(&[
        "cat ~/.ssh/id_rsa | head -n 4\n",
        "-----BEGIN RSA PRIVATE KEY-----\n",
        "MIIEowIBAAKCAQEAleakedLine1\n",
        "MIIEowIBAAKCAQEAleakedLine2\n",
    ]);
    assert_eq!(unclosed, "cat ~/.ssh/id_rsa | head -n 4\n[REDACTED PRIVATE KEY]\n");
}

/// ts: CommandOutputRedactor redacts env assignments and bare tokens split across chunk boundaries
#[test]
fn an_assignment_and_a_token_are_masked_across_pieces() {
    assert_eq!(run_stream(&["GITHUB_TOKEN=", "super_secret_value_123\n", "ok\n"]), "GITHUB_TOKEN=[REDACTED]\nok\n");
    assert_eq!(run_stream(&["found ghp_12345678", "90abcdef123456 in log\n"]), "found [REDACTED] in log\n");
}

// rust-only: main's rules stop at `,`, `;`, `&` and spaces, and at an open quote, so the rest of
// these values stays readable there. None has a shape that another rule knows.
#[test]
fn a_value_is_masked_to_its_end() {
    for (line, expected) in [
        ("DB_PASSWORD=q7,Zp;0x&W3 end", "DB_PASSWORD=[REDACTED]"),
        ("export DB_PASSWORD=q7,Zp;0x&W3", "export DB_PASSWORD=[REDACTED]"),
        ("DB_PASSWORD=\"q7 Zp0x", "DB_PASSWORD=[REDACTED]"),
        ("Cookie: a=q7Zp; b=0xW3", "Cookie: [REDACTED]"),
        ("< set-cookie: sid=q7Zp0xW3; Path=/\r\n", "< set-cookie: [REDACTED]\r\n"),
        ("Authorization: Token q7Zp0xW3", "Authorization: [REDACTED]"),
        (
            "curl -H \"Authorization: Token q7Zp0xW3\" https://a.test/x",
            "curl -H \"Authorization: [REDACTED]\" https://a.test/x",
        ),
        ("{\\\"db_password\\\":\\\"q7 Zp0xW3\\\",\\\"a\\\":1}", "{\\\"db_password\\\":[REDACTED],\\\"a\\\":1}"),
        ("{\"cookie\":\"a=q7Zp; b=0xW3\",\"a\":1}", "{\"cookie\":[REDACTED],\"a\":1}"),
        ("{\\\"cookie\\\":\\\"a=q7Zp; b=0xW3\\\"}", "{\\\"cookie\\\":[REDACTED]}"),
        ("'set-cookie': [ 'a=q7Zp; Path=/', 'b=0xW3' ], etag: 1", "'set-cookie': [REDACTED], etag: 1"),
        ("curl -H \"Authorization: Token q7Zp0xW3", "curl -H \"Authorization: [REDACTED]"),
        ("[\"DB_PASSWORD=q7 Zp,0xW3\",\"A=1\"]", "[\"DB_PASSWORD=[REDACTED]\",\"A=1\"]"),
        ("FOO=1 DB_PASSWORD=q7Zp0xW3 npm test", "FOO=1 DB_PASSWORD=[REDACTED] npm test"),
        ("--db-password=q7Zp0xW3 --page=2", "--db-password=[REDACTED] --page=2"),
    ] {
        assert_eq!(redact_command_output_line(line), expected);
        assert_eq!(redact_command_output_line(expected), expected, "idempotent");
    }
    // The rest of the line belongs to the value when the assignment is the first thing on it.
    for lead in ["+", "-", "> ", "- ", ".env:3:", ".env:", "config/.env-3-", "db.", "ENV ", "set ", "declare -x "] {
        let expected = format!("{lead}DB_PASSWORD=[REDACTED]");
        assert_eq!(redact_command_output_line(&format!("{lead}DB_PASSWORD=q7,Zp 0xW3")), expected);
        assert_eq!(redact_command_output_line(&expected), expected, "idempotent");
    }
    let long = format!("{}_PASSWORD=q7Zp0xW3", "A".repeat(80));
    assert_eq!(redact_command_output_line(&long), format!("{}_PASSWORD=[REDACTED]", "A".repeat(80)));
}

// rust-only: Rust also masks what the app itself knows to be a secret, before any other rule.
#[test]
fn a_registered_secret_is_masked_whole_in_any_place() {
    aiden_shared::redaction::register_secret_values("test-command-output", ["q7,Zp0x W3-registered"]);
    let shown = redact_command_output_line("x DB_PASSWORD=q7,Zp0x W3-registered and q7,Zp0x W3-registered");
    aiden_shared::redaction::clear_secret_group("test-command-output");
    assert_eq!(shown, "x DB_PASSWORD=[REDACTED] and [REDACTED]");
}

// rust-only: main hides every later line of the output, because a key file has no empty line.
/// ts: CommandOutputRedactor treats standalone CR outside key blocks as line boundaries and preserves CRLF inside PEM and PuTTY blocks
#[test]
fn a_putty_key_ends_with_its_file() {
    let key = "PuTTY-User-Key-File-3: ssh-ed25519\nPrivate-Lines: 1\nAAAAq7Zp0xW3\nPrivate-MAC: 00ff\n";
    assert_eq!(run_stream(&[key, "done\n"]), "[REDACTED PRIVATE KEY]\ndone\n");
    assert_eq!(run_stream(&["PuTTY-User-Key-File-2: ssh-rsa\nAAAA\n", "\ndone\n"]), "[REDACTED PRIVATE KEY]\n\ndone\n");
}

/// `cat a.ppk b.pem`, where the first file has no line end: the next key begins behind the number of the first.
#[test]
fn a_key_behind_a_putty_key_without_a_line_end_is_hidden() {
    let first = "PuTTY-User-Key-File-2: ssh-rsa\nEncryption: none\nPrivate-Lines: 1\nabcd\nPrivate-MAC: 3f2a1b9c";
    let body = "MIIEvQIBADANBgkq7Zp0xW3";
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\ndone\n");
    let ppk = format!("PuTTY-User-Key-File-3: ssh-rsa\nPrivate-Lines: 1\n{body}\nPrivate-MAC: 00ff\ndone\n");
    // No key that is known: main hides everything up to an empty line.
    let block = format!("private_key: |\n  {body}\n\ndone\n");
    let mask = "[REDACTED PRIVATE KEY]\n";
    for (second, shown) in
        [(pem, format!("{mask}{mask}done\n")), (ppk, format!("{mask}{mask}done\n")), (block, format!("{mask}\ndone\n"))]
    {
        for between in ["", " "] {
            for text in [format!("{first}{between}{second}"), format!("{first}{between}{second}").replace('\n', "\r\n")]
            {
                let shown = if text.contains('\r') {
                    shown.replace("done\n", "done\r\n").replace("\n\n", "\n\r\n")
                } else {
                    shown.clone()
                };
                assert_eq!(run_stream(&[&text]), shown, "{text:?}");
                for size in [1, 7, 40] {
                    let chars: Vec<char> = text.chars().collect();
                    let pieces: Vec<String> = chars.chunks(size).map(|piece| piece.iter().collect()).collect();
                    let pieces: Vec<&str> = pieces.iter().map(String::as_str).collect();
                    assert_eq!(run_stream(&pieces), shown, "{text:?} in pieces of {size}");
                }
            }
        }
    }
}

// rust-only: main has the limit (command-output-redaction.ts, MAX_OPEN_LINE_CHARS) and no test.
/// The key files of `head -5 a.ppk; cat b.pem` from a program that writes a line and its end separately: only a
/// line that is really empty ends the first one.
#[test]
fn a_line_end_alone_does_not_end_a_putty_key() {
    let start = "PuTTY-User-Key-File-2: ssh-rsa\nEncryption: none\n";
    let pem = "-----BEGIN PRIVATE KEY-----";
    for begin in [pem, "PuTTY-User-Key-File-2: ssh-rsa", &"q7Zp0xW3".repeat(40), "Comment: bob"] {
        for end in ["\n", "\r\n"] {
            let shown = run_stream(&[start, begin, end, "MIIEq7Zp0xW3\n", "-----END PRIVATE KEY-----\n"]);
            assert_eq!(shown, "[REDACTED PRIVATE KEY]\n", "{begin}");
        }
    }
    // The end of a long line is not the last line of the file.
    let long = format!("{}Private-MAC: ", "a".repeat(200));
    let shown = run_stream(&[start, &long, &"0".repeat(115), "\n", "MIIEq7Zp0xW3\n"]);
    assert_eq!(shown, "[REDACTED PRIVATE KEY]\n");
    assert_eq!(run_stream(&[start, "Comment: bob", "\n", "\n", "done\n"]), "[REDACTED PRIVATE KEY]\n\ndone\n");
}

/// A new key behind the end of another one on a line that is too long to be kept.
#[test]
fn a_key_that_begins_on_a_long_line_stays_open() {
    let (begin, end) = ("-----BEGIN PRIVATE KEY-----", "-----END PRIVATE KEY-----");
    let long = format!("{}{end} {begin}", "word ".repeat(14_000));
    let shown = run_stream(&[&format!("{begin}\nMIIE\n"), &long, "q7Zp0", "\nq7Zp0xW3\n", end, "\ndone\n"]);
    assert!(!shown.contains("q7Zp0") && shown.ends_with("done\n"), "{}", &shown[shown.len() - 200..]);
}

/// The first characters behind a name that main does not know look like a word.
#[test]
fn the_start_of_a_value_is_not_shown_while_its_line_arrives() {
    let mut redactor = CommandOutputRedactor::new();
    for piece in ["error: botToken: ", "sommer", "7Zp0xW3"] {
        assert_eq!(redactor.push(piece), "");
        assert!(!redactor.open_line().contains("sommer"), "{}", redactor.open_line());
    }
    assert_eq!(redactor.push("\n"), "error: botToken: [REDACTED]\n");
}

/// A registered secret may have blanks in it and be so long that a line is cut before its end has arrived.
#[test]
fn a_long_line_is_not_cut_inside_a_registered_secret() {
    let secret = "regen und sommer und wind und ".repeat(150);
    aiden_shared::redaction::register_secret_values("test-long-secret", [secret.trim_end()]);
    let line = format!("{}{}", "word ".repeat(12_600), &secret[..3000]);
    let shown = run_stream(&[&line, &secret[3000..], "end\n"]);
    assert!(!shown.contains("regen und"), "{}", &shown[62_900..63_100.min(shown.len())]);
}

#[test]
fn a_line_without_an_end_is_redacted_whole_up_to_the_limit() {
    let mut redactor = CommandOutputRedactor::new();
    // Two bytes a character: the limit counts characters.
    let filler = "é".repeat(MAX_OPEN_LINE_CHARS - 60);
    assert_eq!(redactor.push(&format!("{filler} DB_PASSWORD=q7Zp")), "");
    assert_eq!(redactor.push("0xW3"), "");
    assert_eq!(redactor.open_line(), format!("{filler} DB_PASSWORD=[REDACTED]"));
    // Past the limit the first part is handed out, and the last words wait for what follows.
    let done = redactor.push(&format!(" {}", "x".repeat(60)));
    assert!(done.len() > filler.len() / 2 && done.len() < filler.len(), "{}", done.len());
    assert_eq!(done.clone() + redactor.open_line(), format!("{filler} DB_PASSWORD=[REDACTED] {}", "x".repeat(60)));
    assert_eq!(done + &redactor.push("next\n"), format!("{filler} DB_PASSWORD=[REDACTED] {}next\n", "x".repeat(60)));
    assert_eq!(redactor.push("next\n"), "next\n");

    let mut key = CommandOutputRedactor::new();
    let first = key.push(&format!("-----BEGIN PRIVATE KEY-----{}", "A".repeat(MAX_OPEN_LINE_CHARS)));
    assert_eq!(first, "[REDACTED PRIVATE KEY]");
    assert_eq!(key.push(&"B".repeat(MAX_OPEN_LINE_CHARS)), "");
    assert_eq!(key.push("-----END PRIVATE "), "");
    assert_eq!(key.push("KEY-----after\n"), "after\n");
}

/// A line of `filler` characters, cut by the limit, then `secret` and `after`, in pieces of 8 KiB.
fn cut_line(filler: usize, secret: &str, after: &str) -> String {
    let filler: String = "{\"id\":12},".chars().cycle().take(filler - 1).chain([' ']).collect();
    let line = format!("{filler}{secret}{after}");
    let pieces: Vec<&str> = (0..line.len()).step_by(8192).map(|at| &line[at..line.len().min(at + 8192)]).collect();
    run_stream(&pieces)[filler.len()..].to_owned()
}

// rust-only: a real defect of main (command-output-redaction.ts, `openLineRaw = ""` over
// MAX_OPEN_LINE_CHARS): the part of a secret behind the cut is shown.
#[test]
fn a_secret_at_the_cut_of_a_long_line_stays_masked() {
    let after = format!(",\"next\":1{}\nend\n", " z".repeat(8_000));
    // The piece that passes the limit ends here.
    let cut = 9 * 8192;
    for (secret, shown) in [
        ("\"access_token\":\"q7Zp0xW3SecretValueAbCdEfGhIjKl\"", "\"access_token\":[REDACTED]"),
        ("\"password\":\"q7 Zp0x, W3rest;of secret\"", "\"password\":[REDACTED]"),
        (" ghp_1234567890abcdef123456", " [REDACTED]"),
        ("Bearer q7Zp0xW3SecretValue", "Bearer [REDACTED]"),
        ("-----BEGIN RSA PRIVATE KEY-----MIIEowKeyBody-----END RSA PRIVATE KEY-----", "[REDACTED PRIVATE KEY]"),
        ("https://user:q7Zp0xW3@host.test/", "https://***@host.test/"),
    ] {
        for inside in 0..=secret.len() {
            let text = cut_line(cut - inside, secret, &after);
            assert_eq!(text, format!("{shown}{after}"), "{inside} characters of {secret} before the cut");
        }
    }
}

// rust-only: the masked value itself is longer than what is kept.
#[test]
fn a_long_value_stays_masked_behind_the_cut() {
    let words = "q7Zp 0xW3; ".repeat(20_000);
    // A header ends with its line, and so does an `env` print.
    for name in ["Cookie: ", "DB_PASSWORD=", "x -H \"Authorization: "] {
        let line = format!("{name}{words}");
        let pieces: Vec<&str> = (0..line.len()).step_by(8192).map(|at| &line[at..line.len().min(at + 8192)]).collect();
        assert_eq!(run_stream(&[&pieces[..], &["0xW3\nnext\n"]].concat()), format!("{name}[REDACTED]\nnext\n"));
    }
    // A key that starts in the hidden part still hides the lines after it.
    let line = format!("Cookie: {words}");
    let shown = run_stream(&[&line, "-----BEGIN PRIVATE ", "KEY-----\nMIIEow\n-----END PRIVATE KEY-----\nnext\n"]);
    assert_eq!(shown, "Cookie: [REDACTED]\nnext\n");
    // A word without an end is no secret, and is not held back for ever.
    let mut redactor = CommandOutputRedactor::new();
    let done: usize = (0..40).map(|_| redactor.push(&"A".repeat(8192)).len()).sum();
    assert_eq!(done + redactor.open_line().len(), 40 * 8192);
    assert!(redactor.open_line().len() <= MAX_OPEN_LINE_CHARS);
}

// rust-only: main's pattern is linear for this text; the first Rust version read the rest of the
// line again for every name on it.
/// ts: CommandOutputRedactor scales linearly on 60 KB carriage-return and single-line streams
#[test]
fn a_long_line_is_redacted_in_linear_time() {
    let clock = SystemClock::new();
    let time = |unit: &str, bytes: usize| {
        let text = unit.repeat(bytes / unit.len()) + "\n";
        // One line in one piece, so that the limit of an open line does not hide the growth.
        let best = (0..5).map(|_| {
            let started = clock.monotonic();
            let shown = run_stream(&[&text]);
            assert!(!shown.contains("q7Zp"), "{unit}");
            clock.monotonic().saturating_sub(started)
        });
        best.min().unwrap()
    };
    for unit in [
        "{\"id\":12,\"token\":\"q7Zp0xW3\"},",
        "\"cookie:q7Zp",
        "\"cookie\":\"q7Zp; b\",",
        " --token=q7Zp",
        "token=, ",
        "a:token=,",
        "'token=\"q7Zp",
        "token:[q7Zp",
        "\\\"password\\\":\\\"q7Zp\\\",",
        "-----BEGIN PRIVATE KEY-----q7Zp-----END PRIVATE KEY-----",
        // Names that their words give away, with values of every kind.
        "botToken=q7Zp",
        "dbPassword: {\"q7Zp\", ",
        "PGPASSWORD=\"q7Zp\"\"",
        "aPass=,",
    ] {
        let (small, large) = (time(unit, 64 * 1024), time(unit, 512 * 1024));
        // Eight times the text; quadratic work would take 64 times as long.
        assert!(large < small * 24, "{unit}: {small:?} then {large:?}");
    }
}

// rust-only: where a line is cut changes nothing of what is shown.
#[test]
fn a_long_line_in_pieces_shows_the_same_as_in_one_piece() {
    let parts = [
        "{\"id\":12}",
        ",",
        " ",
        "abc",
        "é漢",
        "[",
        "]",
        ";",
        "\r",
        "x=1 ",
        "\"token\":\"q7Zp0xW3\"",
        " password=q7Zp ",
        " --token=q7Zp,",
        " Bearer q7Zp0xW3Secret ",
        " ghp_q7Zp567890abcdef123456 ",
        "\\\"secret\\\":\\\"q7Zp x\\\"",
        " https://u:q7Zp@h/ ",
        " \"password\": [\"q7Zp\", \"q7Zp\"] ",
        "-----BEGIN PRIVATE KEY-----q7Zp-----END PRIVATE KEY-----",
    ];
    // Any fixed sequence that does not repeat itself soon.
    let mut seed = 12_345_u64;
    let mut next = |below: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((seed >> 33) as usize) % below
    };
    for _ in 0..8 {
        let mut line = String::new();
        while line.len() < 150_000 {
            line.push_str(parts[next(parts.len())]);
        }
        line.push('\n');
        let mut pieces = Vec::new();
        let mut rest = line.as_str();
        while !rest.is_empty() {
            let (piece, after) = rest.split_at(rest.floor_char_boundary(4 + next(20_000)));
            pieces.push(piece);
            rest = after;
        }
        let shown = run_stream(&pieces);
        if let Some(at) = shown.find("q7Zp") {
            panic!("shown: {}", &shown[shown.floor_char_boundary(at.saturating_sub(200))..at + 8]);
        }
        assert!(shown == run_stream(&[&line]), "{} pieces", pieces.len());
    }
}

/// Names that only the shared rule for credential names knows, and forms of their values.
const NAMED: &[(&str, &str)] = &[
    ("PGPASSWORD=q7Zp0xW3vN8", "PGPASSWORD=[REDACTED]"),
    ("DB_PASS=q7Zp0,xW3;vN8", "DB_PASS=[REDACTED]"),
    ("SECRET_KEY_BASE=q7Zp0xW3vN8", "SECRET_KEY_BASE=[REDACTED]"),
    ("botToken=q7Zp0xW3vN8", "botToken=[REDACTED]"),
    ("dbPassword=\"q7Zp0 xW3vN8\"", "dbPassword=[REDACTED]"),
    ("  botToken: 'q7Zp0xW3vN8',", "  botToken: [REDACTED],"),
    ("{\"dbPassword\":\"q7Zp0 xW3vN8\",\"port\":1}", "{\"dbPassword\":[REDACTED],\"port\":1}"),
    (
        "{\"credentials\": {\"user\": \"q7Zp0\", \"key\": \"xW3vN8\"}, \"port\": 1}",
        "{\"credentials\": [REDACTED], \"port\": 1}",
    ),
    ("tool --db-pass q7Zp0xW3vN8 -v", "tool --db-pass [REDACTED] -v"),
    ("Secret Access Key: q7Zp0xW3vN8", "Secret Access Key: [REDACTED]"),
];

// rust-only: main's list of names has none of these, in its shared redactor either.
#[test]
fn the_shared_rule_for_names_holds_for_command_output() {
    for (line, expected) in NAMED {
        assert_eq!(redact_command_output_line(line), *expected);
        assert_eq!(redact_command_output_line(expected), *expected, "idempotent");
        assert_eq!(redact_credential_text(line, REDACTED), *expected, "the shared redactor");
        let text = format!("before\n{line}\nafter\n");
        let shown = format!("before\n{expected}\nafter\n");
        for split in 0..=text.len() {
            let (start, end) = text.split_at(split);
            let mut redactor = CommandOutputRedactor::new();
            let done = redactor.push(start);
            // What is shown while the line is not finished has no part of the value that the name owns.
            let open = done.clone() + redactor.open_line();
            assert!(!["q7Zp", "W3v", "vN8"].iter().any(|part| open.contains(part)), "{split}: {open}");
            assert_eq!(done + &redactor.push(end), shown, "{split}");
        }
        let letters: Vec<String> = text.chars().map(String::from).collect();
        assert_eq!(run_stream(&letters.iter().map(String::as_str).collect::<Vec<_>>()), shown);
    }
    for line in [
        "max_tokens=4096 maxTokens: 4096 tokenCount=3 tokens: 5",
        "nextPageToken: \"CAUQAA\"",
        "PATH=/usr/bin:/bin primaryKey: id CACHE_KEY=linux-v2 RENDER_PASS: shadow",
        "TESTS_PASS=12 pass=12 fail=0 hasCredentials: true",
        "sha256: 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
        "/Users/bob/keys/api_key.txt:12: tokens.map(id)",
        "A password reset mail was sent. Choose a new password and sign in.",
        "The token expired, so ask for a new token.",
        "use --token to sign in, or --no-password",
        "Error: PuTTY-User-Key-File-3: is not supported",
    ] {
        assert_eq!(redact_command_output_line(line), line);
    }
    // Main hides the place in a list too when its name is written like this
    // (`main/shared/command-output-redaction.ts:28`).
    assert_eq!(redact_command_output_line("next_page_token=CAUQAA"), "next_page_token=[REDACTED]");
    assert_eq!(redact_command_output_line("map(token => token.id)"), "map(token =[REDACTED] token.id)");
}

// rust-only: the same at the cut of a long line.
#[test]
fn a_named_secret_at_the_cut_of_a_long_line_stays_masked() {
    // The value of an environment variable ends with white space.
    let after = format!(" next{}\nend\n", " z".repeat(8_000));
    for (secret, shown) in [
        ("PGPASSWORD=q7Zp0xW3SecretValue", "PGPASSWORD=[REDACTED]"),
        ("DB_PASS=q7Zp0xW3SecretValue", "DB_PASS=[REDACTED]"),
        ("SECRET_KEY_BASE=q7Zp0xW3SecretValue", "SECRET_KEY_BASE=[REDACTED]"),
        ("botToken=\"q7Zp0xW3 Secret, Value\"", "botToken=[REDACTED]"),
        ("dbPassword=\"q7Zp0xW3 Secret, Value\"", "dbPassword=[REDACTED]"),
    ] {
        for inside in 0..=secret.len() {
            let text = cut_line(9 * 8192 - inside, secret, &after);
            assert_eq!(text, format!("{shown}{after}"), "{inside} characters of {secret} before the cut");
        }
    }
}
