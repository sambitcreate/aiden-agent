//! port-of: main/services/devices/ssh-host-store.test.ts

use std::collections::BTreeMap;
use std::fs;

use aiden_devices::shared::SshDeviceHostConfig;
use aiden_devices::ssh_host_store::{
    SshHostToolConsent, StoredSshHosts, parse_stored_ssh_hosts, read_ssh_hosts, ssh_hosts_path, write_ssh_hosts,
};
use serde_json::{Value, json};
use tempfile::tempdir;

fn mini() -> SshDeviceHostConfig {
    SshDeviceHostConfig {
        id: "ssh-mini01".to_string(),
        label: "Mac mini".to_string(),
        target: "me@mini.local".to_string(),
        identity_file: None,
        port: Some(2222),
    }
}

/// ts: hosts and their install approvals round-trip, and approvals for removed hosts are dropped
#[test]
fn hosts_and_approvals_round_trip() {
    let dir = tempdir().unwrap();
    assert_eq!(read_ssh_hosts(dir.path()), StoredSshHosts::default());
    let mut consent = BTreeMap::new();
    consent.insert(mini().id, SshHostToolConsent { hub: true, agent: true });
    consent.insert("ssh-gone00".to_string(), SshHostToolConsent { hub: true, agent: false });
    write_ssh_hosts(dir.path(), &StoredSshHosts { hosts: vec![mini()], tool_consent: consent }).unwrap();

    let mut expected_consent = BTreeMap::new();
    expected_consent.insert(mini().id, SshHostToolConsent { hub: true, agent: true });
    assert_eq!(read_ssh_hosts(dir.path()), StoredSshHosts { hosts: vec![mini()], tool_consent: expected_consent });
    let raw: Value = serde_json::from_str(&fs::read_to_string(ssh_hosts_path(dir.path())).unwrap()).unwrap();
    assert_eq!(raw["version"], json!(1));
    assert!(ssh_hosts_path(dir.path()).is_file());
}

/// ts: a damaged or foreign file loads as no hosts rather than partial ones
#[test]
fn damaged_or_foreign_file_loads_empty() {
    let dir = tempdir().unwrap();
    fs::write(ssh_hosts_path(dir.path()), "{not json").unwrap();
    assert_eq!(read_ssh_hosts(dir.path()), StoredSshHosts::default());

    let empty = StoredSshHosts::default();
    assert_eq!(parse_stored_ssh_hosts(&json!({ "version": 2, "hosts": [mini()] }).to_string()), empty);
    assert_eq!(
        parse_stored_ssh_hosts(
            &json!({
                "version": 1,
                "hosts": [
                    mini(),
                    { "id": "ssh-other1", "label": "Mac mini", "target": "-oX", "port": 2222 }
                ]
            })
            .to_string()
        ),
        empty
    );
}

/// ts: agent install approval never survives without hub approval
#[test]
fn agent_approval_never_survives_without_hub() {
    let stored = parse_stored_ssh_hosts(
        &json!({
            "version": 1,
            "hosts": [mini()],
            "toolConsent": { "ssh-mini01": { "hub": false, "agent": true } }
        })
        .to_string(),
    );
    let mut expected = BTreeMap::new();
    expected.insert(mini().id, SshHostToolConsent { hub: false, agent: false });
    assert_eq!(stored.tool_consent, expected);
}
