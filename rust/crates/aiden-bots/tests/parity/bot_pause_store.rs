//! port-of: main/services/bot-pause-store.test.ts

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use aiden_bots::{BOT_PAUSES_FILE, BotPauseError, BotPauseOrigin, BotPauseRecord, BotPauseStore, BotPauseStoreOptions};
use aiden_json::{Value, to_string};
use tempfile::TempDir;

fn with_dir(run: impl FnOnce(&std::path::Path)) {
    let dir = tempfile::tempdir().unwrap();
    run(dir.path());
}

fn store_at(root: &std::path::Path, now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>) -> BotPauseStore {
    let root = root.to_path_buf();
    let mut options = BotPauseStoreOptions::new(move || root.clone());
    if let Some(now) = now {
        options = options.with_now(move || now());
    }
    BotPauseStore::new(options)
}

fn clocked(root: &std::path::Path, clock: Arc<AtomicI64>) -> BotPauseStore {
    store_at(root, Some(Arc::new(move || clock.load(Ordering::SeqCst))))
}

/// ts: a pause survives a restart and pausing again keeps the first time and origin
#[test]
fn a_pause_survives_a_restart_and_pausing_again_keeps_the_first_time_and_origin() {
    with_dir(|dir| {
        let clock = Arc::new(AtomicI64::new(1_000));
        let store = clocked(dir, clock.clone());
        assert_eq!(store.get("bot-a").unwrap(), None);
        assert_eq!(
            store.pause("bot-a", BotPauseOrigin::Mac).unwrap(),
            BotPauseRecord { since: 1_000, by: BotPauseOrigin::Mac }
        );
        clock.store(5_000, Ordering::SeqCst);
        assert_eq!(
            store.pause("bot-a", BotPauseOrigin::Phone).unwrap(),
            BotPauseRecord { since: 1_000, by: BotPauseOrigin::Mac }
        );

        let reopened = store_at(dir, None);
        assert_eq!(reopened.get("bot-a").unwrap(), Some(BotPauseRecord { since: 1_000, by: BotPauseOrigin::Mac }));
        assert_eq!(reopened.get("bot-b").unwrap(), None);
        assert_eq!(
            reopened.list().unwrap(),
            vec![("bot-a".to_owned(), BotPauseRecord { since: 1_000, by: BotPauseOrigin::Mac })]
        );
    });
}

/// ts: unpause returns the record it cleared, once
#[test]
fn unpause_returns_the_record_it_cleared_once() {
    with_dir(|dir| {
        let store = store_at(dir, Some(Arc::new(|| 7)));
        store.pause("bot-a", BotPauseOrigin::Cli).unwrap();
        assert_eq!(store.unpause("bot-a").unwrap(), Some(BotPauseRecord { since: 7, by: BotPauseOrigin::Cli }));
        assert_eq!(store.unpause("bot-a").unwrap(), None);
        assert_eq!(store_at(dir, None).get("bot-a").unwrap(), None);
    });
}

/// ts: deleting a Bot forgets only its pause
#[test]
fn deleting_a_bot_forgets_only_its_pause() {
    with_dir(|dir| {
        let store = store_at(dir, None);
        store.pause("bot-a", BotPauseOrigin::Mac).unwrap();
        store.pause("bot-b", BotPauseOrigin::Mac).unwrap();
        store.forget_bot("bot-a").unwrap();
        store.forget_bot("bot-a").unwrap();
        let reopened = store_at(dir, None);
        assert_eq!(reopened.get("bot-a").unwrap(), None);
        assert_ne!(reopened.get("bot-b").unwrap(), None);
    });
}

/// ts: the file is private to the user
#[test]
fn the_file_is_private_to_the_user() {
    with_dir(|dir| {
        store_at(dir, None).pause("bot-a", BotPauseOrigin::Mac).unwrap();
        let stat = fs::metadata(dir.join(BOT_PAUSES_FILE)).unwrap();
        assert_eq!(stat.permissions().mode() & 0o777, 0o600);
    });
}

/// ts: malformed ids and origins are refused
#[test]
fn malformed_ids_and_origins_are_refused() {
    with_dir(|dir| {
        let store = store_at(dir, None);
        assert!(store.pause("", BotPauseOrigin::Mac).unwrap_err().to_string().contains("Bot"));
        assert!(store.pause(&"x".repeat(500), BotPauseOrigin::Mac).unwrap_err().to_string().contains("Bot"));
        assert!(store.pause("__proto__", BotPauseOrigin::Mac).unwrap_err().to_string().contains("Bot"));
        assert!(store.pause_str("bot-a", "watch").unwrap_err().to_string().contains("origin"));
        assert_eq!(store.get("__proto__").unwrap(), None);
    });
}

/// ts: an unreadable file fails closed: reads throw, writes are refused, the bytes are kept
#[test]
fn an_unreadable_file_fails_closed_reads_throw_writes_are_refused_and_bytes_are_kept() {
    with_dir(|dir| {
        let file = dir.join(BOT_PAUSES_FILE);
        fs::write(&file, "{ not json").unwrap();
        let store = store_at(dir, None);
        assert!(matches!(store.get("bot-a"), Err(BotPauseError::Corrupt)));
        assert!(matches!(store.list(), Err(BotPauseError::Corrupt)));
        assert!(matches!(store.pause("bot-a", BotPauseOrigin::Mac), Err(BotPauseError::Corrupt)));
        assert!(matches!(store.unpause("bot-a"), Err(BotPauseError::Corrupt)));
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ not json");

        store.forget_bot("bot-a").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ not json");
    });
}

/// ts: a file from a newer shape is never trusted or overwritten
#[test]
fn a_file_from_a_newer_shape_is_never_trusted_or_overwritten() {
    with_dir(|dir| {
        let file = dir.join(BOT_PAUSES_FILE);
        let future = to_string(&aiden_json::parse(r#"{"version":2,"bots":{"bot-a":{"since":1,"by":"mac"}}}"#).unwrap());
        fs::write(&file, &future).unwrap();
        let store = store_at(dir, None);
        assert!(matches!(store.get("bot-a"), Err(BotPauseError::Corrupt)));
        assert!(matches!(store.pause("bot-b", BotPauseOrigin::Mac), Err(BotPauseError::Corrupt)));
        assert_eq!(fs::read_to_string(&file).unwrap(), future);
    });
}

/// ts: a record with an unknown origin or extra keys makes the file unreadable
#[test]
fn a_record_with_an_unknown_origin_or_extra_keys_makes_the_file_unreadable() {
    with_dir(|dir| {
        let file = dir.join(BOT_PAUSES_FILE);
        let records =
            [r#"{"since":1,"by":"robot"}"#, r#"{"since":1,"by":"mac","note":"x"}"#, r#"{"since":-1,"by":"mac"}"#];
        for record in records {
            let document: Value =
                aiden_json::parse(&format!(r#"{{"version":1,"bots":{{"bot-a":{record}}}}}"#)).unwrap();
            fs::write(&file, to_string(&document)).unwrap();
            assert!(matches!(store_at(dir, None).get("bot-a"), Err(BotPauseError::Corrupt)));
        }
    });
}

/// ts: fixing an unreadable file takes effect without a restart
#[test]
fn fixing_an_unreadable_file_takes_effect_without_a_restart() {
    with_dir(|dir| {
        let file = dir.join(BOT_PAUSES_FILE);
        fs::write(&file, "garbage").unwrap();
        let store = store_at(dir, Some(Arc::new(|| 3)));
        assert!(matches!(store.get("bot-a"), Err(BotPauseError::Corrupt)));
        fs::write(
            &file,
            to_string(&aiden_json::parse(r#"{"version":1,"bots":{"bot-a":{"since":2,"by":"phone"}}}"#).unwrap()),
        )
        .unwrap();
        assert_eq!(store.get("bot-a").unwrap(), Some(BotPauseRecord { since: 2, by: BotPauseOrigin::Phone }));
        assert_eq!(
            store.pause("bot-b", BotPauseOrigin::Mac).unwrap(),
            BotPauseRecord { since: 3, by: BotPauseOrigin::Mac }
        );
        assert_eq!(store.list().unwrap().len(), 2);
    });
}

#[allow(dead_code)]
fn _tempdir_keeps_alive(_dir: TempDir) {}
