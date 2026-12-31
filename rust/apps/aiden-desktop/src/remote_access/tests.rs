use super::*;
use aiden_analytics::diagnostic_health::{DiagnosticHealth, HealthOptions};
use aiden_analytics::diagnostic_journal::{Journal, JournalOptions, JournalProfile};
use aiden_core::FakeClock;

fn entry(route: &'static str, status: u16, latency_ms: i64) -> RequestLog {
    RequestLog {
        request_id: "req_1".to_owned(),
        route,
        method: "GET".to_owned(),
        route_path: Some("/chats/:chatId".to_owned()),
        status,
        latency_ms,
        device_id_suffix: Some("abcdefgh".to_owned()),
        error_code: None,
    }
}

#[test]
fn remote_requests_feed_the_health_aggregate_and_production_failures_reach_the_journal() {
    let root = aiden_testkit::TempRoot::new();
    let now = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-27T12:00:00.000Z").unwrap();
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(now));
    let journal = Arc::new(Journal::open(JournalOptions::new(
        root.path().join("logs/aiden.log"),
        JournalProfile::Production,
        Arc::clone(&clock),
    )));
    let health =
        Arc::new(DiagnosticHealth::open(HealthOptions::new(root.path().join("logs/diagnostic-health.json"), clock)));
    let diagnostics =
        RemoteDiagnostics { journal: Arc::clone(&journal), health: Arc::clone(&health), production: true };
    record_remote_request(&diagnostics, &entry("chatsList", 200, 12), now);
    record_remote_request(&diagnostics, &entry("chatsList", 503, 40), now);
    record_remote_request(&diagnostics, &entry("botFiles", 200, 2_500), now);

    let remote = health.snapshot().get("days").and_then(aiden_json::Value::as_array).and_then(|days| {
        days[0].get("counts").and_then(aiden_json::Value::as_array).and_then(|counts| counts.first().cloned())
    });
    let remote = remote.expect("a remote count");
    assert_eq!(remote.get("success2xx"), Some(&aiden_json::Value::from(2)));
    assert_eq!(remote.get("serverError5xx"), Some(&aiden_json::Value::from(1)));
    assert_eq!(remote.get("slow"), Some(&aiden_json::Value::from(1)));

    assert!(journal.flush(None));
    let log = std::fs::read_to_string(root.path().join("logs/aiden.log")).unwrap();
    let lines: Vec<&str> = log.lines().filter(|line| line.contains("\"area\":\"remote\"")).collect();
    assert_eq!(lines.len(), 2, "{log}");
    assert!(lines[0].contains("\"remote-request-failed\"") && lines[0].contains("\"statusClass\":\"5xx\""));
    assert!(lines[0].contains("\"routeCategory\":\"chats\""), "{}", lines[0]);
    assert!(lines[1].contains("\"remote-request-slow\"") && lines[1].contains("\"routeCategory\":\"files\""));
    assert!(!log.contains("abcdefgh"), "no device suffix reaches the journal");
}

#[test]
fn development_remote_requests_count_without_journal_events() {
    let root = aiden_testkit::TempRoot::new();
    let now = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-27T12:00:00.000Z").unwrap();
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(now));
    let journal = Arc::new(Journal::open(JournalOptions::new(
        root.path().join("logs/aiden-dev.log"),
        JournalProfile::Development,
        Arc::clone(&clock),
    )));
    let health =
        Arc::new(DiagnosticHealth::open(HealthOptions::new(root.path().join("logs/diagnostic-health.json"), clock)));
    let diagnostics =
        RemoteDiagnostics { journal: Arc::clone(&journal), health: Arc::clone(&health), production: false };
    record_remote_request(&diagnostics, &entry("chatsList", 404, 3_000), now);
    assert!(journal.flush(None));
    assert!(
        !std::fs::read_to_string(root.path().join("logs/aiden-dev.log"))
            .unwrap_or_default()
            .contains("\"area\":\"remote\""),
        "development writes no remote request events"
    );
    assert_eq!(health.snapshot().get("days").and_then(aiden_json::Value::as_array).map(Vec::len), Some(1));
}

#[test]
fn route_categories_match_the_ts_buckets() {
    for (route, category) in [
        ("health", "health"),
        ("pairingStart", "pairing"),
        ("botFiles", "files"),
        ("botsList", "bots"),
        ("workspaceFiles", "workspaces"),
        ("attachmentUpload", "files"),
        ("gitStatus", "git"),
        ("schedulesList", "schedules"),
        ("usageSummary", "usage"),
        ("speechTranscribe", "speech"),
        ("approvalRespond", "chats"),
        ("unknown", "unknown"),
    ] {
        assert_eq!(remote_route_category(route), category, "{route}");
    }
}

/// rust-only: until its state is read, Remote Access answers with the saved id, so this computer is not
/// offered to itself to pair with.
#[test]
fn a_service_that_still_starts_knows_its_own_id() {
    let dir = tempfile::tempdir().unwrap();
    let service = DesktopRemoteHost::new(DesktopRemoteConfig {
        user_data: dir.path().to_owned(),
        app_version: "1.0.0".to_owned(),
        platform: Platform::MacOs,
        clock: Arc::new(FakeClock::new(0)),
        profile: RuntimeProfileId::Development,
        loopback_only: true,
        diagnostics: None,
    });
    assert_eq!(service.instance_id(), PENDING_INSTANCE_ID, "Remote Access was never on");
    std::fs::write(dir.path().join(STATE_FILE), r#"{"instanceId":"this-computer"}"#).unwrap();
    assert_eq!(service.instance_id(), "this-computer");
}
