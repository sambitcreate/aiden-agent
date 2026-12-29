//! Text that only starts like a JavaScript escape. Rust only: main reads UTF-16 units, where no cut can fall inside a letter.

use aiden_subagents::safe_text::{sanitize_subagent_snapshot_text, sanitize_subagent_text};

/// rust-only: byte slices of the port
#[test]
fn an_escape_cut_short_by_a_letter_outside_ascii_is_ordinary_text() {
    for text in [r"C:\xé", r"C:\x4é files", r"C:\uécole", r"C:\u00é1", r"C:\u12日本", r"\x1日", r"\u{é}"] {
        assert_eq!(sanitize_subagent_text(text), text);
        let _ = sanitize_subagent_snapshot_text(text);
    }
}

/// rust-only: no filter cuts a letter in half, whatever stands beside it.
#[test]
fn no_mix_of_marks_and_letters_ends_a_filter() {
    const PARTS: &[&str] = &[
        "\\x",
        "\\u",
        "\\u{",
        "\\0",
        "\\1",
        "\\",
        "%4",
        "%",
        "&#",
        "&#x",
        "&",
        "é",
        "日",
        "\u{1f600}",
        "\u{200b}",
        "\u{212a}",
        "İ",
        "ſ",
        "\u{ff1a}",
        "\u{430}",
        "a",
        "f",
        "1",
        "0",
        "}",
        ";",
        "\"",
        "'",
        "`",
        "```",
        ":",
        "=",
        "?",
        "*",
        "_",
        "[",
        "](",
        "<",
        ">",
        "{",
        "/",
        "//",
        "C:\\",
        "~/",
        "https://",
        "www.",
        "@",
        "-",
        ".",
        " ",
        "  ",
        "\n",
        "\r\n",
        "\t",
        "\u{1}",
        "\u{1b}[1m",
        "password",
        "token",
        "API_KEY",
        "pin",
        "otp",
        "Seed phrase",
        "secret",
        "Bearer ",
        "sk-",
        "ghp_",
        "-----BEGIN PRIVATE KEY-----",
        "-----END",
        "Private-MAC",
        "[REDACTED",
        "[REDACTED]",
        "q7Zp0xW3vN8mT2",
        "|",
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut below = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % limit as u64).unwrap()
    };
    for _ in 0..6_000 {
        let text: String = (0..=below(14)).map(|_| PARTS[below(PARTS.len())]).collect();
        let _ = sanitize_subagent_text(&text);
        let _ = sanitize_subagent_snapshot_text(&text);
        let _ = aiden_shared::credential_text::sanitize_credential_text(&text);
        let _ = aiden_shared::credential_text::sanitize_helper_credential_text(&text);
        let _ = aiden_subagents::safe_text::sanitize_subagent_work_text(&text);
        let _ = aiden_subagents::forked_context::redact_private_fork_text(&text);
        let _ = aiden_shared::redaction::redact_command_failure(&text);
        let _ = aiden_shared::redaction::redact_cut_diagnostic_text(&text);
        let _ = aiden_shared::redaction::redact_untrusted_error(&text, 40);
        let _ = aiden_shared::command_output::redact_command_output_line(&text);
    }
}
