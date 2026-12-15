//! port-of: main/services/telegram/telegram-ownership.test.ts

use std::fs;
use std::sync::Arc;

use aiden_telegram::ownership::{OwnershipAcquireResult, TelegramOwnershipLease, TelegramOwnershipOptions};
use serde_json::json;
use tempfile::TempDir;

/// ts: one live process owns each Telegram profile lease
#[test]
fn one_live_process_owns_each_telegram_profile_lease() {
    let dir = TempDir::new().unwrap();
    let first = TelegramOwnershipLease::new(TelegramOwnershipOptions::new(dir.path().to_path_buf(), "default"));
    let second = TelegramOwnershipLease::new(TelegramOwnershipOptions::new(dir.path().to_path_buf(), "default"));

    assert!(first.acquire().unwrap().acquired);
    assert_eq!(
        second.acquire().unwrap(),
        OwnershipAcquireResult { acquired: false, recovered: false, owner_pid: Some(std::process::id()) }
    );
    first.release();
    assert!(second.acquire().unwrap().acquired);
    second.release();
}

/// ts: a dead stale owner is quarantined and recovered
#[test]
fn dead_stale_owner_is_quarantined_and_recovered() {
    let dir = TempDir::new().unwrap();
    let directory = dir.path().join("telegram-owners");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("work.json"),
        serde_json::to_string(&json!({
            "pid": 2_147_483_647_u32,
            "generation": "old",
            "acquiredAt": 0,
            "heartbeatAt": 0,
        }))
        .unwrap(),
    )
    .unwrap();

    let mut opts = TelegramOwnershipOptions::new(dir.path().to_path_buf(), "work");
    opts.now = Some(Arc::new(|| 50_000));
    opts.stale_ms = 1_000;
    let lease = TelegramOwnershipLease::new(opts);
    assert_eq!(lease.acquire().unwrap(), OwnershipAcquireResult { acquired: true, recovered: true, owner_pid: None });
    lease.release();
}
