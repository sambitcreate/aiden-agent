//! port-of: renderer/shared/keep-awake.test.ts

use aiden_json::json;
use aiden_keep_awake::{KeepAwakeStatus, keep_awake_status_line, parse_keep_awake_status};
use std::collections::BTreeMap;

fn base() -> KeepAwakeStatus {
    KeepAwakeStatus {
        supported: true,
        enabled: true,
        holding: false,
        paused_while_idle: false,
        counts: BTreeMap::new(),
    }
}

/// ts: the live line says what keeps the computer awake
#[test]
fn the_live_line_says_what_keeps_the_computer_awake() {
    assert_eq!(keep_awake_status_line(&base()).as_deref(), Some("Not needed right now"));

    let mut counts = BTreeMap::new();
    counts.insert("chat".to_owned(), 1);
    assert_eq!(
        keep_awake_status_line(&KeepAwakeStatus { holding: true, counts, ..base() }).as_deref(),
        Some("Keeping awake: 1 chat working")
    );

    let mut counts = BTreeMap::new();
    counts.insert("chat".to_owned(), 2);
    counts.insert("job".to_owned(), 1);
    counts.insert("check".to_owned(), 3);
    assert_eq!(
        keep_awake_status_line(&KeepAwakeStatus { holding: true, counts, ..base() }).as_deref(),
        Some("Keeping awake: 2 chats working, 1 background job running, 3 checks running")
    );

    let mut counts = BTreeMap::new();
    counts.insert("check-back".to_owned(), 1);
    counts.insert("wake-up".to_owned(), 2);
    assert_eq!(
        keep_awake_status_line(&KeepAwakeStatus { holding: true, counts, ..base() }).as_deref(),
        Some("Keeping awake: 1 check-back due soon, 2 Bot wake-ups due soon")
    );

    let mut counts = BTreeMap::new();
    counts.insert("goal".to_owned(), 1);
    assert_eq!(
        keep_awake_status_line(&KeepAwakeStatus { holding: true, counts, ..base() }).as_deref(),
        Some("Keeping awake: 1 goal being checked")
    );

    let mut counts = BTreeMap::new();
    counts.insert("chat".to_owned(), 1);
    counts.insert("goal".to_owned(), 2);
    assert_eq!(
        keep_awake_status_line(&KeepAwakeStatus { holding: true, counts, ..base() }).as_deref(),
        Some("Keeping awake: 1 chat working, 2 goals being checked")
    );

    assert_eq!(
        keep_awake_status_line(&KeepAwakeStatus { holding: true, ..base() }).as_deref(),
        Some("Keeping awake for one more minute")
    );
    assert_eq!(
        keep_awake_status_line(&KeepAwakeStatus { paused_while_idle: true, ..base() }).as_deref(),
        Some("Paused: nobody has used this computer for 4 hours")
    );
    assert_eq!(
        keep_awake_status_line(&KeepAwakeStatus { enabled: false, ..base() }).as_deref(),
        Some("Off: this computer sleeps as usual")
    );
    assert_eq!(keep_awake_status_line(&KeepAwakeStatus { supported: false, ..base() }), None);
}

/// ts: a malformed status from main reads as unsupported, and bad counts are dropped
#[test]
fn a_malformed_status_reads_as_unsupported_and_bad_counts_are_dropped() {
    assert!(!parse_keep_awake_status(&json!(null)).supported);

    let parsed = parse_keep_awake_status(&json!({
        "supported": true,
        "enabled": true,
        "holding": true,
        "counts": { "chat": 1, "job": -2, "check": 1.5, "goal": 1, "other": 4 },
    }));
    assert!(parsed.supported);
    assert!(parsed.enabled);
    assert!(parsed.holding);
    assert_eq!(parsed.counts.get("chat").copied(), Some(1));
    assert_eq!(parsed.counts.get("goal").copied(), Some(1));
    assert_eq!(parsed.counts.len(), 2, "{:?}", parsed.counts);
}
