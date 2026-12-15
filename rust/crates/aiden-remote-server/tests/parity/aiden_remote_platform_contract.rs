//! port-of: main/services/aiden-remote-platform-contract.test.ts
//!
//! The TS case greps `aiden-remote-service-main.ts` for the Bonjour publisher factory, the
//! platform's Linux lifecycle and the Bot route gates. The port asserts the same behaviour: the
//! publisher's service name/TXT/record type and backend selection, and that a host without Bot
//! support refuses Bot routes and advertises no Bot capability.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use aiden_json::Value;
use aiden_remote_server::bonjour::{
    BONJOUR_SERVICE_TYPE, BonjourBackend, BonjourRecord, aiden_remote_bonjour_backend,
    aiden_remote_bonjour_service_name, discovery_hostname_hint, dns_sd_arguments, publishes_on_lan,
};

use crate::support::{App, Options};

/// ts: Remote runtime keeps Linux lifecycle and Bot route gates explicit
#[tokio::test]
async fn remote_runtime_keeps_linux_lifecycle_and_bot_route_gates_explicit() {
    // `createAidenRemoteBonjourPublisher(writeRemoteLog)`: macOS publishes through dns-sd, every
    // other platform through the in-process mDNS publisher.
    assert_eq!(aiden_remote_bonjour_backend("darwin"), BonjourBackend::DnsSd);
    assert_eq!(aiden_remote_bonjour_backend("linux"), BonjourBackend::InProcess);
    assert_eq!(aiden_remote_bonjour_backend("win32"), BonjourBackend::InProcess);

    // The record name is `<display name> [<sha256(instanceId)[0..6]>]`, at most 63 UTF-8 bytes.
    let instance = "instance-abcdef0123456789";
    let digest = {
        use sha2::Digest as _;
        sha2::Sha256::digest(instance.as_bytes())
    };
    let suffix: String = digest.iter().take(3).map(|byte| format!("{byte:02x}")).collect();
    let plain = aiden_remote_bonjour_service_name("Studio Mac", instance);
    assert_eq!(plain, format!("Studio Mac [{suffix}]"));
    let long = aiden_remote_bonjour_service_name(&"é".repeat(80), instance);
    assert!(long.len() <= 63, "{} bytes", long.len());
    assert!(long.ends_with(&format!(" [{suffix}]")));
    assert!(!long.contains('\u{fffd}'), "a scalar is never split");
    assert_eq!(aiden_remote_bonjour_service_name("", instance), format!("Aiden [{suffix}]"));

    // TXT carries v=1 and the instance id; a hostname is added only when known.
    let record = BonjourRecord::new(instance, "Studio Mac", 49_220, Some("studio.local"));
    assert_eq!(record.name, plain);
    assert_eq!(record.service_type, BONJOUR_SERVICE_TYPE);
    assert_eq!(record.port, 49_220);
    assert_eq!(
        record.txt,
        [
            ("v".to_owned(), "1".to_owned()),
            ("instance".to_owned(), instance.to_owned()),
            ("hostname".to_owned(), "studio.local".to_owned()),
        ]
    );
    let without_host = BonjourRecord::new(instance, "Studio Mac", 49_220, None);
    assert_eq!(without_host.txt, record.txt[..2].to_vec());
    assert_eq!(without_host.txt.len(), 2);
    assert_eq!(
        dns_sd_arguments(&record),
        [
            "-R".to_owned(),
            plain.clone(),
            "_aiden-agent._tcp".to_owned(),
            "local.".to_owned(),
            "49220".to_owned(),
            "v=1".to_owned(),
            format!("instance={instance}"),
            "hostname=studio.local".to_owned(),
        ]
    );
    // `publishBonjour` publishes only for a LAN connection mode and passes a `.local` hostname
    // hint only when it is a valid local DNS name. (Publishing itself is never run in tests: the
    // macOS backend would announce on the real network.)
    assert!(publishes_on_lan("lan"));
    assert!(publishes_on_lan("both"));
    assert!(!publishes_on_lan("tailscale"));
    assert_eq!(discovery_hostname_hint("studio").as_deref(), Some("studio.local"));
    assert_eq!(discovery_hostname_hint("studio.local").as_deref(), Some("studio.local"));
    assert_eq!(discovery_hostname_hint("studio.example.com"), None);
    assert_eq!(discovery_hostname_hint("-studio"), None);
    assert_eq!(discovery_hostname_hint(&format!("{}.local", "a".repeat(250))), None);

    // Bot routes stay closed while the host does not support Bots, and no Bot capability or
    // feature is advertised to a phone.
    let app = App::new(Options {
        capabilities: vec!["bot:read", "chat:read", "chat:write", "server:read"],
        accepts_bot: true,
        ..Options::default()
    })
    .await;
    let bots = app.get("/bots").await;
    assert_eq!(bots.status, 404);
    assert_eq!(
        bots.json().unwrap().get("error").and_then(|e| e.get("message")).and_then(Value::as_str),
        Some("This endpoint is unavailable.")
    );
    let server = app.get("/server").await;
    let body = server.json().unwrap();
    let capabilities: Vec<&str> = body
        .get("serverCapabilities")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert!(capabilities.iter().all(|capability| !capability.starts_with("bot:")), "{capabilities:?}");
    let features: Vec<&str> =
        body.get("features").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
    assert!(features.iter().all(|feature| !feature.starts_with("bot-")), "{features:?}");
}
