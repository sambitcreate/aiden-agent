//! port-of: renderer/lib/device-foreground.test.ts
//!
//! Port of `renderer/lib/device-foreground.test.ts`.

use aiden_devices::client::{
    DeviceForegroundApp, DeviceForegroundFeed, SseParser, foreground_feed_url, parse_foreground_app_value,
};
use aiden_devices::shared::DeviceStreamGrant;
use serde_json::json;

fn app(id: &str, pid: Option<u32>) -> DeviceForegroundApp {
    DeviceForegroundApp { id: id.to_owned(), pid }
}

/// ts: parseForegroundEvent maps serve-sim's appstate payloads
#[test]
fn parse_foreground_event_maps_serve_sims_appstate_payloads() {
    let parse = |value| parse_foreground_app_value(&value);
    assert_eq!(parse(json!({ "bundleId": "com.apple.Maps", "pid": 42 })), Some(Some(app("com.apple.Maps", Some(42)))));
    assert_eq!(parse(json!({ "bundleId": "com.example" })), Some(Some(app("com.example", None))));
    assert_eq!(parse(json!({ "bundleId": null })), Some(None));
    assert_eq!(parse(json!({ "bundleId": "" })), Some(None));
    assert_eq!(parse(json!({ "bundleId": 7 })), None);
    assert_eq!(parse(json!("nope")), None);
}

/// ts: createSseParser joins data lines, handles CRLF, and waits for complete events
#[test]
fn the_sse_parser_joins_data_lines_handles_crlf_and_waits_for_complete_events() {
    let mut parser = SseParser::default();
    assert!(parser.push(": keep-alive\n\ndata: {\"a\":").is_empty());
    assert_eq!(parser.push("1}\r\n\r\ndata: one\ndata: two\n\n"), ["{\"a\":1}", "one\ntwo"]);
}

/// ts: subscribeDeviceForeground reads the proxied feed and stops on unsubscribe
#[test]
fn the_feed_is_read_through_the_proxy_and_stops_on_unsubscribe() {
    let grant = DeviceStreamGrant { origin: "http://127.0.0.1:4100".into(), token: "tok".into(), expires_at: 60_000 };
    assert_eq!(
        foreground_feed_url(&grant, "local", "AB CD"),
        "http://127.0.0.1:4100/vendor/serve-sim/appstate?device=AB+CD&t=tok&host=local"
    );
    let mut feed = DeviceForegroundFeed::default();
    let mut seen = feed.push(b"data: {\"bundleId\":\"com.apple.Preferences\",\"pid\":9}\n\ndata: not json\n\n");
    seen.extend(feed.push(b"data: {\"bundleId\":null}\n\n"));
    feed.stop();
    seen.extend(feed.push(b"data: {\"bundleId\":\"com.late\"}\n\n"));
    assert_eq!(seen, [Some(app("com.apple.Preferences", Some(9))), None]);
}
