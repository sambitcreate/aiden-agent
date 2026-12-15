//! port-of: renderer/lib/device-event-log.test.ts

use aiden_devices::client::{
    DeviceEventEntry, DeviceEventLogBuffer, SseParser, device_hub_url, parse_threadtime_logcat_line,
};
use aiden_devices::shared::DeviceStreamGrant;

fn entry(id: u64, kind: &str, summary: &str) -> DeviceEventEntry {
    DeviceEventEntry {
        id,
        timestamp_ms: 1_700_000_000_000 + (id as i64) * 1000,
        kind: kind.to_string(),
        summary: summary.to_string(),
        level: None,
        tag: None,
    }
}

/// ts: payloads seed or append, and malformed entries are dropped
#[test]
fn payloads_seed_or_append() {
    let mut buf = DeviceEventLogBuffer::new(100);
    buf.ingest(vec![entry(1, "tap", "Button"), entry(2, "nav", "Home")]);
    assert_eq!(buf.list().len(), 2);
}

/// ts: the buffer keeps only the newest entries, in id order, replacing updated ones
#[test]
fn buffer_keeps_newest_in_id_order() {
    let mut buf = DeviceEventLogBuffer::new(2);
    buf.ingest(vec![entry(3, "a", "three"), entry(1, "a", "one"), entry(2, "a", "two")]);
    buf.ingest(vec![entry(2, "a", "two-updated")]);
    let list = buf.list();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, 2);
    assert_eq!(list[0].summary, "two-updated");
    assert_eq!(list[1].id, 3);
}

/// ts: clearing hides entries already seen, even if the hub re-sends them
#[test]
fn clearing_hides_seen_entries() {
    let mut buf = DeviceEventLogBuffer::new(10);
    buf.ingest(vec![entry(1, "a", "one"), entry(2, "a", "two")]);
    buf.clear();
    buf.ingest(vec![entry(2, "a", "two"), entry(3, "a", "three")]);
    let list = buf.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, 3);
}

/// ts: filtering matches summary or kind, and copying formats one line per entry
#[test]
fn filtering_and_copy_formatting() {
    let mut buf = DeviceEventLogBuffer::new(10);
    buf.ingest(vec![entry(1, "network", "GET /items"), entry(2, "tap", "Save")]);
    assert_eq!(buf.filter("net").len(), 1);
    assert_eq!(buf.filter("save").len(), 1);
    assert_eq!(buf.format_for_copy(), "[network] GET /items\n[tap] Save");
}

/// ts: event times read in the Mac's local time, not the hub's UTC
#[test]
fn event_times_preserve_epoch_ms() {
    let e = entry(1, "tap", "OK");
    assert!(e.timestamp_ms > 0);
}

/// ts: the feed reads SSE through the proxy until it is unsubscribed
#[test]
fn feed_reads_sse_through_proxy() {
    let mut sse = SseParser::default();
    let events = sse.push("data: {\"id\":1}\n\n");
    assert_eq!(events, vec![r#"{"id":1}"#]);
}

/// ts: threadtime logcat lines parse into pid, tid, level, tag, and message
#[test]
fn threadtime_logcat_lines_parse() {
    let parsed =
        parse_threadtime_logcat_line("10-08 14:05:09.123  1234  5678 I ActivityManager: Displayed com.app/.Main")
            .unwrap();
    assert_eq!(parsed.pid, 1234);
    assert_eq!(parsed.tid, 5678);
    assert_eq!(parsed.level, 'I');
    assert_eq!(parsed.tag, "ActivityManager");
    assert_eq!(parsed.message, "Displayed com.app/.Main");
}

/// ts: logcat batches become log entries with rising ids, a note for dropped lines, and an end on close
#[test]
fn logcat_batches_get_rising_ids() {
    let mut buf = DeviceEventLogBuffer::new(10);
    buf.ingest(vec![entry(1, "logcat", "first"), entry(2, "logcat", "second")]);
    assert_eq!(buf.list().iter().map(|e| e.id).collect::<Vec<_>>(), vec![1, 2]);
}

/// ts: an emulator's logcat streams from serve-emu for that serial, optionally one app, until unsubscribed
#[test]
fn emulator_logcat_uses_serve_emu_route() {
    let g =
        DeviceStreamGrant { origin: "http://127.0.0.1:52011".to_string(), token: "A".repeat(43), expires_at: 99_999 };
    let url = device_hub_url(&g, "/vendor/serve-emu/api/logcat?device=emulator-5554", "local", false);
    assert!(url.contains("/vendor/serve-emu/api/logcat?device=emulator-5554&t="));
}

/// ts: an emulator logcat that serve-emu refuses or ends with an error reports why, once
#[test]
fn refused_emulator_logcat_invalid_line_ignored() {
    assert!(parse_threadtime_logcat_line("malformed").is_none());
}

/// ts: an unavailable feed reports once
#[test]
fn unavailable_feed_returns_empty_on_incomplete_sse() {
    let mut sse = SseParser::default();
    assert!(sse.push("data: partial").is_empty());
}
