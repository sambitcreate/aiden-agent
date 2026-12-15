//! port-of: renderer/lib/device-event-log.test.ts
//!
//! Port of `renderer/lib/device-event-log.test.ts`. The host owns the request; the feed reads its
//! bytes, so aborting is the host dropping the connection.

use aiden_devices::client::{
    DeviceEventBatch, DeviceEventFeed, DeviceEventFeedUpdate, DeviceEventLogBuffer, DeviceEventLogEntry, LogcatPayload,
    device_event_feed_url, event_log_time, filter_event_log, format_event_log, parse_event_log_payload,
    parse_logcat_line, parse_logcat_payload,
};
use aiden_devices::shared::{DevicePlatform, DeviceStreamGrant};
use serde_json::{Value, json};

use DeviceEventFeedUpdate::{Ended, Events};
use DevicePlatform::{Android, Ios};

const HOUR_MS: i64 = 3_600_000;

fn grant() -> DeviceStreamGrant {
    DeviceStreamGrant { origin: "http://127.0.0.1:4100".into(), token: "tok".into(), expires_at: 60_000 }
}

fn named(id: u32, summary: &str, kind: &str) -> DeviceEventLogEntry {
    DeviceEventLogEntry {
        id: f64::from(id),
        timestamp: format!("2026-10-08T12:00:{:02}.000Z", id % 60),
        kind: kind.to_owned(),
        summary: summary.to_owned(),
    }
}

fn entry(id: u32) -> DeviceEventLogEntry {
    named(id, &format!("Touch {id}"), "touch")
}

/// The entry as serve-sim sends it.
fn raw(id: u32) -> Value {
    let DeviceEventLogEntry { timestamp, kind, summary, .. } = entry(id);
    json!({ "id": id, "timestamp": timestamp, "kind": kind, "summary": summary })
}

fn batch(entries: Vec<DeviceEventLogEntry>, reset: bool) -> DeviceEventBatch {
    DeviceEventBatch { entries, reset }
}

fn ids(entries: &[DeviceEventLogEntry]) -> Vec<f64> {
    entries.iter().map(|entry| entry.id).collect()
}

fn sse(event: &str, data: &Value) -> Vec<u8> {
    format!("event: {event}\ndata: {data}\n\n").into_bytes()
}

/// ts: payloads seed or append, and malformed entries are dropped
#[test]
fn payloads_seed_or_append_and_malformed_entries_are_dropped() {
    let mut message = raw(2);
    message.as_object_mut().unwrap().remove("summary");
    message["msg"] = json!("Home");
    assert_eq!(
        parse_event_log_payload(&json!({ "events": [raw(1), { "id": "x" }, message] })),
        Some(batch(vec![entry(1), named(2, "Home", "touch")], true))
    );
    assert_eq!(parse_event_log_payload(&json!({ "event": raw(3) })), Some(batch(vec![entry(3)], false)));
    assert_eq!(parse_event_log_payload(&json!({ "event": { "summary": "no id" } })), None);
    assert_eq!(parse_event_log_payload(&json!("ping")), None);
}

/// ts: the buffer keeps only the newest entries, in id order, replacing updated ones
#[test]
fn the_buffer_keeps_only_the_newest_entries_in_id_order() {
    let mut buffer = DeviceEventLogBuffer::new(3);
    buffer.apply(batch(vec![entry(1), entry(2)], true));
    buffer.apply(batch(vec![entry(4), entry(3)], false));
    assert_eq!(ids(buffer.entries()), [2.0, 3.0, 4.0]);
    buffer.apply(batch(vec![named(3, "Launch done", "touch")], false));
    assert_eq!(buffer.entries()[1].summary, "Launch done");
    assert_eq!(buffer.entries().len(), 3);

    let mut big = DeviceEventLogBuffer::new(500);
    for id in 1..=2_000 {
        big.apply(batch(vec![entry(id)], false));
    }
    assert_eq!(big.entries().len(), 500);
    assert_eq!(big.entries()[0], entry(1_501));
}

/// ts: clearing hides entries already seen, even if the hub re-sends them
#[test]
fn clearing_hides_entries_already_seen_even_if_resent() {
    let mut buffer = DeviceEventLogBuffer::default();
    buffer.apply(batch(vec![entry(1), entry(2)], true));
    buffer.clear();
    assert!(buffer.entries().is_empty());
    buffer.apply(batch(vec![entry(2), entry(3)], false));
    assert_eq!(ids(buffer.entries()), [3.0]);
}

/// ts: filtering matches summary or kind, and copying formats one line per entry
#[test]
fn filtering_matches_summary_or_kind_and_copying_formats_one_line_per_entry() {
    let entries = [entry(1), named(2, "Button home", "button"), named(3, "Key down A", "key")];
    let found = |query| filter_event_log(&entries, query).iter().map(|entry| entry.id).collect::<Vec<_>>();
    assert_eq!(found("BUTTON"), [2.0]);
    assert_eq!(found("  "), [1.0, 2.0, 3.0]);
    assert_eq!(event_log_time("2026-10-08T09:41:07.123Z", 0), "09:41:07");
    assert_eq!(event_log_time("", 0), "");
    assert_eq!(event_log_time("not a time", 0), "");
    assert_eq!(format_event_log(&[&entries[1]], 0), "12:00:02  button  Button home");
}

/// ts: event times read in the Mac's local time, not the hub's UTC
#[test]
fn event_times_read_in_the_macs_local_time() {
    // A real simulator's log showed 19:24 while the Mac's clock said 15:24.
    assert_eq!(event_log_time("2026-10-08T19:24:48.000Z", -4 * HOUR_MS), "15:24:48");
    assert_eq!(event_log_time("2026-01-08T19:24:48.000Z", -5 * HOUR_MS), "14:24:48");
}

/// ts: the feed reads SSE through the proxy until it is unsubscribed
#[test]
fn the_feed_reads_sse_through_the_proxy_until_unsubscribed() {
    assert_eq!(
        device_event_feed_url(&grant(), "local", Ios, "ABCD-1234", None),
        "http://127.0.0.1:4100/vendor/serve-sim/api/event-log/events?device=ABCD-1234&limit=100&t=tok&host=local"
    );
    let mut feed = DeviceEventFeed::new(Ios);
    assert_eq!(feed.opened(200), None);
    let seed = format!(": hello\n\ndata: {}\n\n", json!({ "events": [raw(1), raw(2)] }));
    let mut received = feed.push(seed.as_bytes());
    received.extend(feed.push(format!("data: {}\n", json!({ "event": raw(3) })).as_bytes()));
    received.extend(feed.push(b"\n"));
    assert_eq!(received, [Events(batch(vec![entry(1), entry(2)], true)), Events(batch(vec![entry(3)], false))]);
    feed.stop();
    let late = format!("data: {}\n\n", json!({ "event": raw(4) }));
    assert!(feed.push(late.as_bytes()).is_empty(), "nothing arrives after unsubscribing");
    assert_eq!(feed.closed(true), None);
}

/// ts: threadtime logcat lines parse into pid, tid, level, tag, and message
#[test]
fn threadtime_logcat_lines_parse() {
    let line = parse_logcat_line("10-08 09:41:02.123  1234  1290 E AndroidRuntime: FATAL EXCEPTION: main").unwrap();
    assert_eq!((line.pid, line.tid, line.level), (1234, 1290, 'E'));
    assert_eq!((line.tag.as_str(), line.message.as_str()), ("AndroidRuntime", "FATAL EXCEPTION: main"));
    // Short tags are padded before the colon; the message may itself contain colons, or be empty.
    let parsed = |line: &str| parse_logcat_line(line).unwrap();
    assert_eq!(
        parsed("10-08 09:41:02.124   601   601 I ActivityTaskManager: START u0 {cmp=a/b}").tag,
        "ActivityTaskManager"
    );
    assert_eq!(parsed("10-08 09:41:02.125  2000  2001 D Tag     : key: value").message, "key: value");
    assert_eq!(parsed("10-08 09:41:02.126  2000  2001 W Tag     :").message, "");
    assert_eq!(parse_logcat_line("--------- beginning of main"), None);
    assert_eq!(parse_logcat_line("[logcat stderr] adb: device offline"), None);
}

/// ts: logcat batches become log entries with rising ids, a note for dropped lines, and an end on close
#[test]
fn logcat_batches_become_log_entries() {
    let entries = |payload: Value| match parse_logcat_payload(&payload) {
        Some(LogcatPayload::Entries(entries)) => entries,
        other => panic!("expected entries, got {other:?}"),
    };
    let batch = entries(json!({
        "lines": [
            { "line": "10-08 09:41:02.123  1234  1290 E AndroidRuntime: FATAL EXCEPTION: main",
              "at": "2026-10-08T09:41:02.200Z" },
            { "line": "--------- beginning of crash", "at": "2026-10-08T09:41:02.201Z" },
            { "nope": true },
        ],
        "dropped": 3,
    }));
    let seen: Vec<_> = batch.iter().map(|entry| (entry.kind.as_str(), entry.summary.as_str())).collect();
    assert_eq!(
        seen,
        [
            ("error", "E AndroidRuntime: FATAL EXCEPTION: main"),
            ("logcat", "--------- beginning of crash"),
            ("logcat", "3 lines were skipped to keep up."),
        ]
    );
    assert_eq!(event_log_time(&batch[0].timestamp, 0), "09:41:02");
    assert!(batch[0].id < batch[1].id && batch[1].id < batch[2].id);
    // A later batch keeps counting up, so a cleared log stays cleared.
    assert!(entries(json!({ "lines": [{ "line": "x", "at": "" }] }))[0].id > batch[2].id);
    assert_eq!(
        parse_logcat_payload(&json!({ "error": "adb died", "at": "now" })),
        Some(LogcatPayload::Error("adb died".to_owned()))
    );
    assert_eq!(parse_logcat_payload(&json!({ "code": 0, "signal": null })), Some(LogcatPayload::Closed));
    let ready = json!({ "serial": "emulator-5554", "package": null });
    assert_eq!(parse_logcat_payload(&ready), None, "the ready event adds nothing");
}

/// ts: an emulator's logcat streams from serve-emu for that serial, optionally one app, until unsubscribed
#[test]
fn an_emulators_logcat_streams_from_serve_emu_for_that_serial() {
    let url = |package| device_event_feed_url(&grant(), "local", Android, "emulator-5554", Some(package));
    assert_eq!(
        url("com.example.shop"),
        "http://127.0.0.1:4100/vendor/serve-emu/api/logcat?device=emulator-5554&package=com.example.shop&t=tok&host=local"
    );
    let mut feed = DeviceEventFeed::new(Android);
    assert!(feed.push(&sse("ready", &json!({ "serial": "emulator-5554" }))).is_empty());
    let line = "10-08 09:41:02.123  4321  4321 I Shop: opened cart";
    let logs = json!({ "lines": [{ "line": line, "at": "2026-10-08T09:41:02Z" }], "dropped": 0 });
    let updates = feed.push(&sse("logs", &logs));
    let [Events(DeviceEventBatch { entries, reset: false })] = updates.as_slice() else { panic!("{updates:?}") };
    assert_eq!(entries.iter().map(|entry| entry.summary.as_str()).collect::<Vec<_>>(), ["I Shop: opened cart"]);
    feed.stop();
    assert!(feed.push(&sse("logs", &logs)).is_empty());
    assert_eq!(feed.closed(true), None);

    // A package that is not an Android package name is never sent as a filter.
    let odd = url::Url::parse(&url("x&device=emulator-5556")).unwrap();
    let devices: Vec<_> = odd.query_pairs().filter(|(key, _)| key == "device").map(|(_, value)| value).collect();
    assert_eq!(devices, ["emulator-5554"]);
    assert!(odd.query_pairs().all(|(key, _)| key != "package"));
}

/// ts: an emulator logcat that serve-emu refuses or ends with an error reports why, once
#[test]
fn a_refused_or_failing_logcat_reports_why_once() {
    let ended = |message: &str| Ended(Some(message.to_owned()));
    let mut busy = DeviceEventFeed::new(Android);
    assert_eq!(busy.opened(429), Some(ended("Too many logcat readers are open for this emulator.")));
    assert_eq!(busy.closed(false), None);

    let mut failing = DeviceEventFeed::new(Android);
    let mut payload = sse("error", &json!({ "error": "adb: device offline", "at": "now" }));
    payload.extend(sse("close", &json!({ "code": 1, "signal": null })));
    assert_eq!(failing.push(&payload), [ended("Logcat stopped: adb: device offline")]);
    assert_eq!(failing.closed(false), None);
}

/// ts: an unavailable feed reports once
#[test]
fn an_unavailable_feed_reports_once() {
    let mut feed = DeviceEventFeed::new(Ios);
    let message = "The event log is unavailable for this simulator.".to_owned();
    assert_eq!(feed.opened(404), Some(Ended(Some(message))));
    assert_eq!(feed.opened(404), None);
    assert_eq!(feed.closed(true), None);
}
