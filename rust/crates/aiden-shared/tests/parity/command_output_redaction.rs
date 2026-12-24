//! rust-only: the cases of `main/shared/command-output-redaction.test.ts` as of main #1157.

use aiden_shared::command_output::{CommandOutputRedactor, MAX_OPEN_LINE_CHARS, redact_command_output_line};

/// What a reader shows after these pieces: the finished lines, then the open one.
fn run_stream(chunks: &[&str]) -> String {
    let mut redactor = CommandOutputRedactor::new();
    let mut out = String::new();
    for chunk in chunks {
        out.push_str(&redactor.push(chunk));
    }
    out + redactor.open_line()
}

// rust-only: main's "redactCommandOutputLine redacts env vars, dotenv secrets, headers, bare tokens, and URL credentials"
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

// rust-only: main's "redactCommandOutputLine preserves ordinary non-secret command output"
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

// rust-only: main's "CommandOutputRedactor redacts multiline PEM blocks even when split across arbitrary chunks or unclosed"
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

    let unclosed = run_stream(&[
        "cat ~/.ssh/id_rsa | head -n 4\n",
        "-----BEGIN RSA PRIVATE KEY-----\n",
        "MIIEowIBAAKCAQEAleakedLine1\n",
        "MIIEowIBAAKCAQEAleakedLine2\n",
    ]);
    assert_eq!(unclosed, "cat ~/.ssh/id_rsa | head -n 4\n[REDACTED PRIVATE KEY]\n");
}

// rust-only: main's "CommandOutputRedactor redacts env assignments and bare tokens split across chunk boundaries"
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
        ("{\\\"db_password\\\":\\\"q7Zp0xW3\\\"}", "{\\\"db_password\\\":[REDACTED]"),
        ("FOO=1 DB_PASSWORD=q7Zp0xW3 npm test", "FOO=1 DB_PASSWORD=[REDACTED] npm test"),
        ("--db-password=q7Zp0xW3 --page=2", "--db-password=[REDACTED] --page=2"),
    ] {
        assert_eq!(redact_command_output_line(line), expected);
        assert_eq!(redact_command_output_line(expected), expected, "idempotent");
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
#[test]
fn a_putty_key_ends_with_its_file() {
    let key = "PuTTY-User-Key-File-3: ssh-ed25519\nPrivate-Lines: 1\nAAAAq7Zp0xW3\nPrivate-MAC: 00ff\n";
    assert_eq!(run_stream(&[key, "done\n"]), "[REDACTED PRIVATE KEY]\ndone\n");
    assert_eq!(run_stream(&["PuTTY-User-Key-File-2: ssh-rsa\nAAAA\n", "\ndone\n"]), "[REDACTED PRIVATE KEY]\n\ndone\n");
}

// rust-only: main has the limit (command-output-redaction.ts, MAX_OPEN_LINE_CHARS) and no test.
#[test]
fn a_line_without_an_end_is_redacted_whole_up_to_the_limit() {
    let mut redactor = CommandOutputRedactor::new();
    // Two bytes a character: the limit counts characters.
    let filler = "é".repeat(MAX_OPEN_LINE_CHARS - 60);
    assert_eq!(redactor.push(&format!("{filler} DB_PASSWORD=q7Zp")), "");
    assert_eq!(redactor.push("0xW3"), "");
    assert_eq!(redactor.open_line(), format!("{filler} DB_PASSWORD=[REDACTED]"));
    let done = redactor.push(&format!(" {}", "x".repeat(60)));
    assert_eq!(done, format!("{filler} DB_PASSWORD=[REDACTED] {}", "x".repeat(60)));
    assert_eq!(redactor.open_line(), "");
    assert_eq!(redactor.push("next\n"), "next\n");

    let mut key = CommandOutputRedactor::new();
    let first = key.push(&format!("-----BEGIN PRIVATE KEY-----{}", "A".repeat(MAX_OPEN_LINE_CHARS)));
    assert_eq!(first, "[REDACTED PRIVATE KEY]");
    assert_eq!(key.push(&"B".repeat(MAX_OPEN_LINE_CHARS)), "");
    assert_eq!(key.push("-----END PRIVATE "), "");
    assert_eq!(key.push("KEY-----after\n"), "after\n");
}
