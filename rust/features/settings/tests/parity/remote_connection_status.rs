//! port-of: renderer/lib/remote-connection-status.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "the parity harness fails loudly")]

use aiden_feature_settings::remote_access::{
    REMOTE_DEVICE_ACTIVE_WINDOW_MS, RemoteDeviceView, group_remote_devices, remote_connection_summary,
};

const NOW: i64 = 2_000_000;

fn device(id: &str, last_seen_at: i64, revoked_at: Option<i64>) -> RemoteDeviceView {
    RemoteDeviceView {
        id: id.to_owned(),
        name: id.to_owned(),
        device_type: "iphone".to_owned(),
        client_version: "1".to_owned(),
        capabilities: Vec::new(),
        created_at: 1,
        last_seen_at,
        revoked_at,
    }
}

fn ids(devices: &[RemoteDeviceView]) -> Vec<String> {
    devices.iter().map(|device| device.id.clone()).collect()
}

/// ts: groups recent, inactive, and revoked devices without overstating an offline service
#[test]
fn groups_recent_inactive_and_revoked_devices_without_overstating_an_offline_service() {
    let devices = vec![
        device("recent", NOW - REMOTE_DEVICE_ACTIVE_WINDOW_MS, None),
        device("pending", 0, None),
        device("inactive", NOW - REMOTE_DEVICE_ACTIVE_WINDOW_MS - 1, None),
        device("revoked", NOW - 10, Some(NOW - 5)),
    ];

    let running = group_remote_devices(&devices, NOW, true);
    assert_eq!(ids(&running.active), vec!["recent"]);
    assert_eq!(ids(&running.pending), vec!["pending"]);
    assert_eq!(ids(&running.inactive), vec!["inactive"]);
    assert_eq!(ids(&running.previous), vec!["revoked"]);

    let stopped = group_remote_devices(&devices, NOW, false);
    assert!(stopped.active.is_empty());
    assert_eq!(ids(&stopped.pending), vec!["pending"]);
    assert_eq!(ids(&stopped.inactive), vec!["recent", "inactive"]);
}

/// ts: connection summary favors actionable service state over device counts
#[test]
fn connection_summary_favors_actionable_service_state_over_device_counts() {
    assert_eq!(remote_connection_summary(false, false, None, 2), "Off");
    assert_eq!(remote_connection_summary(true, false, None, 2), "Needs attention");
    assert_eq!(remote_connection_summary(true, true, None, 0), "Ready for a device");
    assert_eq!(remote_connection_summary(true, true, None, 2), "2 recently active");
}
