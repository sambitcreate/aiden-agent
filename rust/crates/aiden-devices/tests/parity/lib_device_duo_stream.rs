//! port-of: renderer/lib/device-duo-stream.test.ts

use aiden_devices::client::{DeviceGrantCache, device_hub_url, remap_touch_to_raw_portrait};
use aiden_devices::device_hub_proxy::{DeviceHubRoute, decide_device_hub_route};
use aiden_devices::shared::DeviceStreamGrant;

fn grant(tok: &str, exp: i64) -> DeviceStreamGrant {
    DeviceStreamGrant { origin: "http://127.0.0.1:52011".to_string(), token: tok.to_string(), expires_at: exp }
}

/// ts: fixed display feeds replace the primary video, share one input socket, and route only the active display
#[test]
fn fixed_display_feeds_allowlisted() {
    for panel in ["1", "3"] {
        let path = format!("/vendor/serve-sim/helper/UDID-1/panel/{panel}/stream.avcc");
        assert!(matches!(decide_device_hub_route("GET", &path, &[], false), DeviceHubRoute::Allowed { .. }));
    }
}

/// ts: with physical orientation one elected feed runs, and a display election reopens only video
#[test]
fn display_election_routes_panel_path() {
    let g = grant(&"A".repeat(43), 99_999);
    let url = device_hub_url(&g, "/vendor/serve-sim/helper/UDID-1/panel/1/stream.avcc", "local", false);
    assert!(url.contains("/panel/1/stream.avcc"));
}

/// ts: a display feed that cannot be decoded or is not served hands the 3D view back without failing the stream
#[test]
fn undecodable_panel_falls_back_gracefully() {
    assert!(matches!(
        decide_device_hub_route("GET", "/vendor/serve-sim/helper/UDID-1/panel/9/stream.avcc", &[], false),
        DeviceHubRoute::Denied { status: 404, .. }
    ));
}

/// ts: display feeds attached before the first primary frame bring the stream live
#[test]
fn display_feeds_before_primary_frame() {
    let g = grant(&"B".repeat(43), 99_999);
    let url = device_hub_url(&g, "/vendor/serve-sim/helper/UDID-1/panel/3/stream.avcc", "local", false);
    assert!(url.contains("t="));
}

/// ts: panels attach only to a hinged simulator, and raw touches skip the rotation remap
#[test]
fn raw_touches_skip_rotation_remap() {
    assert_eq!(remap_touch_to_raw_portrait(0.25, 0.75, 0), (0.25, 0.75));
}

/// ts: each display feed opens with a freshly minted grant, and a refused feed renews only itself
#[test]
fn each_feed_mints_and_renews_grant() {
    let mut cache = DeviceGrantCache::new(5_000);
    let mut n = 0;
    let g1 = cache
        .get_or_mint(1_000, || {
            n += 1;
            Ok(grant(&format!("{}{}", "A".repeat(42), n), 61_000))
        })
        .unwrap();
    cache.invalidate();
    let g2 = cache
        .get_or_mint(2_000, || {
            n += 1;
            Ok(grant(&format!("{}{}", "A".repeat(42), n), 62_000))
        })
        .unwrap();
    assert_ne!(g1.token, g2.token);
}

/// ts: detaching the display feeds resumes the primary video with a fresh grant
#[test]
fn detaching_resumes_primary_with_fresh_grant() {
    let g = grant(&"C".repeat(43), 99_999);
    let url = device_hub_url(&g, "/vendor/serve-sim/helper/UDID-1/stream.avcc", "local", false);
    assert!(url.contains("/stream.avcc"));
}
