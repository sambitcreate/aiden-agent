//! Tests of main's `main/shared/stderr-diagnostics.test.ts` (#1149), which this branch's
//! TypeScript does not have yet. Two cases there have no Rust form: strings cannot hold lone
//! surrogates, and the redactor is not replaceable.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_shared::redaction::{clear_secret_group, replace_secret_group};
use aiden_shared::stderr_diagnostics::{
    DEFAULT_STDERR_MAX_BUFFER_BYTES, StderrDiagnosticFramer, StderrTail, strip_ansi,
};

type Records = Arc<Mutex<Vec<String>>>;

fn framer(max_buffer_bytes: usize) -> (StderrDiagnosticFramer, Records) {
    let records = Records::default();
    let sink = Arc::clone(&records);
    let framer = StderrDiagnosticFramer::with_max_buffer_bytes(max_buffer_bytes, move |record| {
        sink.lock().unwrap_or_else(PoisonError::into_inner).push(record);
    });
    (framer, records)
}

fn taken(records: &Records) -> Vec<String> {
    std::mem::take(&mut *records.lock().unwrap_or_else(PoisonError::into_inner))
}

// rust-only: main's "stripAnsi removes CSI colors, OSC titles, and 2-byte escape sequences"
#[test]
fn strip_ansi_removes_csi_colors_osc_titles_and_two_byte_escapes() {
    let input = "\x1b[31merror:\x1b[0m \x1b]0;window title\x07connected \x1bMdone";
    assert_eq!(strip_ansi(input), "error: connected done");
}

// rust-only: main's "stderr framer groups multiline JSON and Node util.inspect blocks and redacts secrets before emitting"
#[test]
fn the_framer_groups_multiline_blocks_and_redacts_them() {
    let group = "test:stderr-framer-secrets";
    let opaque = "mcp-opaque-stderr-secret-8842";
    replace_secret_group(group, [opaque]);
    let (mut framer, records) = framer(DEFAULT_STDERR_MAX_BUFFER_BYTES);

    framer.push("\x1b[33m{\x1b[0m\n");
    framer.push(&format!(
        "  \"level\": \"error\",\n  \"note\": \"brace }} inside string\",\n  \"secret\": \"{opaque}\",\n"
    ));
    framer.push("  \"token\": \"Bearer supersecrettoken12345\"\n}\n");
    framer.push("\x1b[31mMcpError [ERR_AUTH]: failed {\x1b[0m\n");
    framer.push("  status: 401,\n");
    framer.push("  url: 'https://alice:hunter2@api.example.com/v1?token=leak123'\n");
    framer.push("}\n");
    framer.push("trailing line without newline");
    framer.flush();
    clear_secret_group(group);

    let records = taken(&records);
    assert_eq!(records.len(), 3, "{records:?}");
    assert!(records[0].starts_with("{\n") && records[0].ends_with("\n}"));
    assert!(records[0].contains("brace } inside string"));
    assert!(records[1].starts_with("McpError [ERR_AUTH]: failed {\n") && records[1].ends_with("\n}"));
    assert_eq!(records[2], "trailing line without newline");
    let all = records.join("\n");
    for leaked in ["\x1b[", opaque, "supersecrettoken12345", "hunter2", "leak123"] {
        assert!(!all.contains(leaked), "{leaked} in {all}");
    }
}

// rust-only: main's "stderr framer enforces the 64 KiB buffer bound and recovers cleanly for subsequent records"
#[test]
fn the_framer_enforces_its_bound_and_recovers() {
    assert_eq!(DEFAULT_STDERR_MAX_BUFFER_BYTES, 64 * 1024);
    let (mut framer, records) = framer(1024);
    framer.push(&"a".repeat(2048));
    framer.push("\nrecovered line\n");
    framer.push("{\n");
    framer.push(&format!("  \"big\": \"{}\"\n", "b".repeat(1200)));
    framer.push("}\n");
    framer.push("after block overflow\n");
    framer.flush();

    let records = taken(&records);
    assert!(records.len() >= 3);
    assert!(records.iter().all(|record| record.len() <= 1024));
    assert!(records.iter().any(|record| record == "recovered line"));
    assert!(records.iter().any(|record| record == "after block overflow"));
}

// rust-only: main's "stderr framer groups multiline PEM blocks and redacts before truncating oversized records"
#[test]
fn the_framer_groups_pem_blocks_and_redacts_before_truncating() {
    let group = "test:stderr-framer-pem";
    let opaque = "stderr-framer-oversized-secret-7742";
    replace_secret_group(group, [opaque]);
    let (mut framer, records) = framer(512);
    framer.push("-----BEGIN RSA PRIVATE KEY-----\n");
    framer.push("MIIEowIBAAKCAQEAprivatekeybody\n");
    framer.push("-----END RSA PRIVATE KEY-----\n");
    framer.push(&format!("{} {opaque} tail\n", "x".repeat(500)));
    framer.flush();
    clear_secret_group(group);

    let records = taken(&records);
    assert_eq!(records.len(), 2, "{records:?}");
    assert_eq!(records[0], "[redacted]");
    assert!(!records[1].contains("stderr-fram"));
    assert!(records[1].contains("[redacted]"));
    assert!(records[1].len() <= 512);
}

// rust-only: main's "stderr framer drops oversized PEM key bodies until the END line"
#[test]
fn the_framer_drops_oversized_pem_bodies_until_the_end_line() {
    let (mut framer, records) = framer(256);
    framer.push("-----BEGIN PRIVATE KEY-----\n");
    framer.push(&format!("{}\n", "MIIEowIBAAKCAQEA".repeat(30)));
    framer.push("MOREKEYMATERIAL\n");
    framer.push("-----END PRIVATE KEY-----\n");
    framer.push("after pem\n");
    framer.flush();

    let records = taken(&records);
    assert!(!records.iter().any(|record| record.contains("MIIE") || record.contains("MOREKEY")), "{records:?}");
    assert!(records.iter().any(|record| record == "after pem"));
}

// rust-only: a private key after a label must not leak line by line, and prose that names the marker is kept.
#[test]
fn a_private_key_may_start_inside_a_line() {
    let (mut framer, records) = framer(1024);
    framer.push("key: -----BEGIN PRIVATE KEY-----\nMIIEowIBAAKCAQEAbody\n-----END PRIVATE KEY-----\n");
    framer.push("PEM must start with -----BEGIN PRIVATE KEY-----\nat loadKey (key.js:1)\n");
    framer.flush();
    assert_eq!(taken(&records), ["key: [redacted]", "PEM must start with [redacted]", "at loadKey (key.js:1)"]);
}

// rust-only: a credential is removed at every split point, including inside a character and at a forced cut.
#[test]
fn a_secret_split_at_any_byte_or_by_the_bound_never_leaks() {
    let group = "test:stderr-framer-splits";
    let secret = "clé-漢-secret-mcp-7788";
    replace_secret_group(group, [secret]);
    let line = format!("before {secret} after\n");
    for split in 0..line.len() {
        let (mut framer, records) = framer(1024);
        framer.push_bytes(&line.as_bytes()[..split]);
        framer.push_bytes(&line.as_bytes()[split..]);
        framer.flush();
        assert_eq!(taken(&records), ["before [redacted] after"], "split at {split}");
    }
    // The line outgrows the bound while the secret is still arriving.
    for (split, _) in secret.char_indices().skip(3) {
        let (mut framer, records) = framer(256);
        framer.push(&format!("{} {}", "x".repeat(260), &secret[..split]));
        framer.push(&format!("{} rest\nnext\n", &secret[split..]));
        framer.flush();
        let records = taken(&records).join("\n");
        assert!(!records.contains("clé") && !records.contains("7788"), "split at {split}: {records}");
        assert!(records.ends_with("next"));
    }
    clear_secret_group(group);
}

// rust-only: a line cut at the bound can still end, or start, a private key in its dropped rest.
#[test]
fn a_key_marker_in_the_dropped_rest_of_an_oversized_line_is_still_seen() {
    let filler = "A".repeat(300);
    for (end, start) in [("-----END PRIVATE", " KEY----- trailing\n"), ("", "-----END PRIVATE KEY-----\n")] {
        let (mut framer, records) = framer(256);
        framer.push(&format!("-----BEGIN PRIVATE KEY-----{filler}"));
        framer.push(&format!("{filler}{end}"));
        framer.push(start);
        framer.push("server ready\n");
        framer.flush();
        let records = taken(&records);
        assert_eq!(records.last().map(String::as_str), Some("server ready"), "{records:?}");
        assert!(!records.join("\n").contains("AAAA"), "{records:?}");
    }
    let (mut framer, records) = framer(256);
    framer.push(&"log ".repeat(80));
    framer.push("then -----BEGIN PRIVATE ");
    framer.push("KEY-----\nc2VjcmV0LWtleS1ib2R5LWxpbmU=\n-----END PRIVATE KEY-----\nserver ready\n");
    framer.flush();
    let records = taken(&records);
    assert!(!records.join("\n").contains("c2VjcmV0"), "{records:?}");
    assert_eq!(records.last().map(String::as_str), Some("server ready"));
}

// rust-only: the bounded tail both transports keep.
#[test]
fn the_tail_keeps_the_last_records_on_character_boundaries() {
    let mut tail = StderrTail::new(8);
    assert!(tail.is_empty());
    tail.push("first");
    tail.push("漢漢");
    assert_eq!(tail.last(100), "t\n漢漢");
    assert_eq!(tail.last(4), "漢");
}
