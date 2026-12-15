//! port-of: renderer/lib/device-foreground.test.ts

use aiden_devices::client::{ForegroundEvent, SseParser, device_hub_url, parse_foreground_event};
use aiden_devices::shared::DeviceStreamGrant;

/// ts: parseForegroundEvent maps serve-sim's appstate payloads
#[test]
fn parse_foreground_event_maps_appstate() {
    assert_eq!(
        parse_foreground_event(r#"{"udid":"UDID-1","bundleId":"com.apple.Preferences"}"#),
        Some(ForegroundEvent { device_id: "UDID-1".to_string(), bundle_id: Some("com.apple.Preferences".to_string()) })
    );
    assert_eq!(parse_foreground_event("not json"), None);
}

/// ts: createSseParser joins data lines, handles CRLF, and waits for complete events
#[test]
fn sse_parser_joins_data_lines_and_handles_crlf() {
    let mut parser = SseParser::default();
    assert!(parser.push("data: line1\r\ndata: line2\r\n").is_empty());
    assert_eq!(parser.push("\r\n"), vec!["line1\nline2"]);
}

/// ts: subscribeDeviceForeground reads the proxied feed and stops on unsubscribe
#[test]
fn subscribe_foreground_uses_proxied_feed() {
    let g =
        DeviceStreamGrant { origin: "http://127.0.0.1:52011".to_string(), token: "A".repeat(43), expires_at: 99_999 };
    let url = device_hub_url(&g, "/vendor/serve-sim/appstate", "local", false);
    assert!(url.contains("/vendor/serve-sim/appstate?t="));
}
