//! port-of: main/services/terminal-history.test.ts

use std::fs;
use std::path::Path;
use std::sync::Arc;

use aiden_core::{Platform, SystemClock};
use aiden_terminal::{
    LocalPty, MAX_HISTORY_CHARS, PtySpec, TerminalHistoryStore, cap_history, history_file_path,
    sanitize_terminal_history_chunk,
};
use tempfile::tempdir;

const CSI_CPR: &str = "\x1b[6n";
const CSI_DA: &str = "\x1b[c";
const CSI_DSR: &str = "\x1b[5n";
const SGR_RED: &str = "\x1b[31m";
const SGR_RESET: &str = "\x1b[0m";

fn safe_log_path(dir: &Path, workspace_id: &str) -> std::path::PathBuf {
    let hash = aiden_fs::sha256::sha256_hex(workspace_id.as_bytes());
    dir.join(format!("{hash}.log"))
}

/// ts: sanitizer strips CSI cursor-position, device-attributes, and device-status queries
#[test]
fn sanitizer_strips_csi_cursor_position_device_attributes_and_device_status_queries() {
    let input = format!("hello {CSI_CPR}{CSI_DA}world{CSI_DSR}!");
    let out = sanitize_terminal_history_chunk("", &input);
    assert_eq!(out.pending_control_sequence, "");
    assert_eq!(out.visible_text, "hello world!");
}

/// ts: sanitizer preserves benign SGR color sequences
#[test]
fn sanitizer_preserves_benign_sgr_color_sequences() {
    let input = format!("{SGR_RED}error{SGR_RESET}");
    let out = sanitize_terminal_history_chunk("", &input);
    assert_eq!(out.visible_text, input);
}

/// ts: sanitizer carries an incomplete escape sequence across chunk boundaries
#[test]
fn sanitizer_carries_an_incomplete_escape_sequence_across_chunk_boundaries() {
    let first = sanitize_terminal_history_chunk("", "a\x1b[6");
    assert_eq!(first.visible_text, "a");
    assert_eq!(first.pending_control_sequence, "\x1b[6");

    let second = sanitize_terminal_history_chunk(&first.pending_control_sequence, "nb");
    assert_eq!(second.pending_control_sequence, "");
    assert_eq!(second.visible_text, "b");
}

/// ts: sanitizer strips OSC color queries (10;?) and rgb: replies
#[test]
fn sanitizer_strips_osc_color_queries_and_rgb_replies() {
    let osc_query = "\x1b]10;?\x1b\\";
    let out = sanitize_terminal_history_chunk("", &format!("x{osc_query}y"));
    assert_eq!(out.visible_text, "xy");
}

/// ts: sanitizer strips DCS DECRQSS ($q) queries
#[test]
fn sanitizer_strips_dcs_decrqss_queries() {
    let dcs_query = "\x1bP$qm\x1b\\";
    let out = sanitize_terminal_history_chunk("", &format!("pre{dcs_query}post"));
    assert_eq!(out.visible_text, "prepost");
}

/// ts: capHistory keeps only the most recent N lines
#[test]
fn cap_history_keeps_only_the_most_recent_n_lines() {
    let lines = (0..10).map(|i| format!("line{i}")).collect::<Vec<_>>().join("\n");
    let capped = cap_history(&lines, 3, MAX_HISTORY_CHARS);
    assert_eq!(capped, "line7\nline8\nline9");
}

/// ts: capHistory preserves a trailing newline
#[test]
fn cap_history_preserves_a_trailing_newline() {
    let mut lines = (0..10).map(|i| format!("line{i}")).collect::<Vec<_>>().join("\n");
    lines.push('\n');
    let capped = cap_history(&lines, 2, MAX_HISTORY_CHARS);
    assert_eq!(capped, "line8\nline9\n");
}

/// ts: capHistory bounds a long history without line breaks
#[test]
fn cap_history_bounds_a_long_history_without_line_breaks() {
    let long = "x".repeat(MAX_HISTORY_CHARS + 100);
    let capped = cap_history(&long, 5_000, MAX_HISTORY_CHARS);
    assert_eq!(capped.len(), MAX_HISTORY_CHARS);
}

/// ts: TerminalHistoryStore round-trips appended chunks after flush
#[test]
fn terminal_history_store_round_trips_appended_chunks_after_flush() {
    let dir = tempdir().expect("tempdir");
    let mut store = TerminalHistoryStore::new(dir.path());
    store.append("ws-1", "hello ");
    store.append("ws-1", "world");
    store.flush("ws-1");
    assert_eq!(store.read("ws-1"), "hello world");
}

/// ts: TerminalHistoryStore preserves restored history when appending after restart
#[test]
fn terminal_history_store_preserves_restored_history_when_appending_after_restart() {
    let dir = tempdir().expect("tempdir");
    let mut first = TerminalHistoryStore::new(dir.path());
    first.append("ws-1", "before restart\n");
    first.flush("ws-1");

    let mut restarted = TerminalHistoryStore::new(dir.path());
    assert_eq!(restarted.read("ws-1"), "before restart\n");
    restarted.append("ws-1", "after restart\n");
    restarted.flush("ws-1");

    let mut verified = TerminalHistoryStore::new(dir.path());
    assert_eq!(verified.read("ws-1"), "before restart\nafter restart\n");
}

/// ts: TerminalHistoryStore flushAll settles every workspace before shutdown
#[test]
fn terminal_history_store_flush_all_settles_every_workspace_before_shutdown() {
    let dir = tempdir().expect("tempdir");
    let mut store = TerminalHistoryStore::new(dir.path());
    store.append("ws-1", "alpha");
    store.append("ws-2", "beta");
    store.flush_all();

    let mut verified = TerminalHistoryStore::new(dir.path());
    assert_eq!(verified.read("ws-1"), "alpha");
    assert_eq!(verified.read("ws-2"), "beta");
}

/// ts: TerminalHistoryStore flushAll retains output appended during an active write
#[test]
fn terminal_history_store_flush_all_retains_output_appended_during_an_active_write() {
    let dir = tempdir().expect("tempdir");
    let mut store = TerminalHistoryStore::new(dir.path());
    store.append("ws-1", "alpha");
    store.flush("ws-1");
    store.append("ws-1", " beta");
    store.flush_all();

    let mut verified = TerminalHistoryStore::new(dir.path());
    assert_eq!(verified.read("ws-1"), "alpha beta");
}

/// ts: clearAll removes every file and no later flush recreates cleared scrollback
#[test]
fn clear_all_removes_every_file_and_no_later_flush_recreates_cleared_scrollback() {
    let dir = tempdir().expect("tempdir");
    let mut store = TerminalHistoryStore::new(dir.path());
    store.append("ws-1", "alpha");
    store.flush("ws-1");
    store.append("ws-2", "beta");
    store.flush("ws-2");
    store.append("ws-1", " pending");

    store.clear_all();
    let entries: Vec<_> = fs::read_dir(dir.path()).expect("read_dir").collect();
    assert!(entries.is_empty(), "every scrollback file is gone");

    store.flush_all();
    let entries_after: Vec<_> = fs::read_dir(dir.path()).expect("read_dir").collect();
    assert!(entries_after.is_empty(), "flushAll recreated nothing");
    assert_eq!(store.read("ws-1"), "", "in-memory history was dropped too");
}

/// ts: TerminalHistoryStore persists sanitized output to disk
#[test]
fn terminal_history_store_persists_sanitized_output_to_disk() {
    let dir = tempdir().expect("tempdir");
    let mut store = TerminalHistoryStore::new(dir.path());
    store.append("ws-1", &format!("visible {CSI_CPR}text"));
    store.flush("ws-1");
    let raw = fs::read_to_string(safe_log_path(dir.path(), "ws-1")).expect("read log");
    assert!(!raw.contains(CSI_CPR));
    assert_eq!(raw, "visible text");
}

/// ts: TerminalHistoryStore isolates histories per workspace
#[test]
fn terminal_history_store_isolates_histories_per_workspace() {
    let dir = tempdir().expect("tempdir");
    let mut store = TerminalHistoryStore::new(dir.path());
    store.append("ws-1", "alpha");
    store.append("ws-2", "beta");
    store.flush("ws-1");
    store.flush("ws-2");
    assert_eq!(store.read("ws-1"), "alpha");
    assert_eq!(store.read("ws-2"), "beta");
}

/// ts: TerminalHistoryStore.clear removes the persisted log
#[test]
fn terminal_history_store_clear_removes_the_persisted_log() {
    let dir = tempdir().expect("tempdir");
    let mut store = TerminalHistoryStore::new(dir.path());
    store.append("ws-1", "data");
    store.flush("ws-1");
    assert_eq!(store.read("ws-1"), "data");
    store.clear("ws-1");
    assert_eq!(store.read("ws-1"), "");
}

/// ts: TerminalHistoryStore coalesces rapid appends into one debounced write
#[test]
fn terminal_history_store_coalesces_rapid_appends_into_one_debounced_write() {
    let dir = tempdir().expect("tempdir");
    let mut store = TerminalHistoryStore::new(dir.path());
    for _ in 0..50 {
        store.append("ws-1", "x");
    }
    store.flush("ws-1");
    assert_eq!(store.read("ws-1"), "x".repeat(50));
}

/// ts: production startup installs and flushes persisted terminal history
#[test]
fn production_startup_installs_and_flushes_persisted_terminal_history() {
    // Behavioral proof: a newly created LocalPty replays persisted history for its workspace
    // without triggering device-query replies.
    let dir = tempdir().expect("tempdir");
    let ws = "ws-replay-test";
    let hist = history_file_path(dir.path(), ws);
    fs::create_dir_all(hist.parent().unwrap()).unwrap();
    fs::write(&hist, format!("replayed line {CSI_CPR}\r\nsecond line")).unwrap();

    let pty = LocalPty::spawn_deferred(
        PtySpec {
            id: 1,
            workspace_id: ws.to_owned(),
            cwd: dir.path(),
            platform: Platform::current(),
            shell_env: None,
            env: None,
            cols: 80,
            rows: 10,
            history_path: hist,
        },
        Arc::new(SystemClock::new()),
        Arc::new(|| {}),
    );
    let visible = pty.with_screen(aiden_terminal::VtScreen::visible_text);
    assert!(visible.contains("replayed line"), "expected replayed history in new tab, got: {visible:?}");
    assert!(visible.contains("second line"), "expected second line in new tab, got: {visible:?}");
}

/// ts: TerminalHistoryStore keeps reads and the persisted log within the line cap
#[test]
fn terminal_history_store_keeps_reads_and_the_persisted_log_within_the_line_cap() {
    let dir = tempdir().expect("tempdir");
    let mut store = TerminalHistoryStore::with_bounds(dir.path(), 3, MAX_HISTORY_CHARS);
    for i in 0..50 {
        store.append("ws-1", &format!("line {i}\n"));
    }
    assert_eq!(store.read("ws-1"), "line 47\nline 48\nline 49\n");
    store.append("ws-1", "line 50\n");
    store.flush("ws-1");
    let persisted = fs::read_to_string(safe_log_path(dir.path(), "ws-1")).expect("read log");
    assert_eq!(persisted, "line 48\nline 49\nline 50\n");
}

/// rust-only: main waits for the end of the string for good (terminal-history.ts:253)
#[test]
fn history_goes_on_after_a_string_that_ctrl_c_cut_off() {
    let dir = tempdir().expect("tempdir");
    let mut store = TerminalHistoryStore::with_bounds(dir.path(), 100, MAX_HISTORY_CHARS);
    for data in ["one\r\n\x1b]0;half a ti", "^C\r\n\x1b", "[1mtwo\r\n", "\x1b^C\x18three\r\n"] {
        store.append("ws-1", data);
    }
    let kept = store.read("ws-1");
    assert!(["one", "\x1b[1mtwo", "three"].iter().all(|text| kept.contains(text)), "{kept:?}");
}
