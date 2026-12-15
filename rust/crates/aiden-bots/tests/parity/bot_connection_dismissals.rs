//! port-of: main/services/bot-connection-dismissals.test.ts

use std::fs;
use std::os::unix::fs::PermissionsExt;

use aiden_bots::{BOT_CONNECTION_DISMISSALS_FILE, BotConnectionDismissalStore, BotConnectionDismissalStoreOptions};
use tempfile::TempDir;

fn with_dir(run: impl FnOnce(&std::path::Path)) {
    let dir = TempDir::new().unwrap();
    run(dir.path());
}

fn store_at(root: &std::path::Path, now: Option<i64>) -> BotConnectionDismissalStore {
    let root = root.to_path_buf();
    let mut options = BotConnectionDismissalStoreOptions::new(move || root.clone());
    if let Some(now) = now {
        options = options.with_now(move || now);
    }
    BotConnectionDismissalStore::new(options)
}

/// ts: a Not now dismissal is remembered per Bot across restarts
#[test]
fn a_not_now_dismissal_is_remembered_per_bot_across_restarts() {
    with_dir(|dir| {
        let store = store_at(dir, Some(42));
        assert_eq!(store.is_dismissed("bot-a", "gmail").unwrap(), false);
        store.dismiss("bot-a", "gmail").unwrap();
        store.dismiss("bot-a", "gmail").unwrap();
        assert_eq!(store.is_dismissed("bot-a", "gmail").unwrap(), true);
        assert_eq!(store.is_dismissed("bot-b", "gmail").unwrap(), false);
        assert_eq!(store.is_dismissed("bot-a", "notion").unwrap(), false);
        let reopened = store_at(dir, None);
        assert_eq!(reopened.is_dismissed("bot-a", "gmail").unwrap(), true);
        assert_eq!(reopened.list("bot-a").unwrap(), vec!["gmail"]);
        assert!(reopened.list("bot-b").unwrap().is_empty());
    });
}

/// ts: deleting a Bot forgets its dismissals only
#[test]
fn deleting_a_bot_forgets_its_dismissals_only() {
    with_dir(|dir| {
        let store = store_at(dir, None);
        store.dismiss("bot-a", "gmail").unwrap();
        store.dismiss("bot-b", "notion").unwrap();
        store.forget_bot("bot-a").unwrap();
        let reopened = store_at(dir, None);
        assert_eq!(reopened.is_dismissed("bot-a", "gmail").unwrap(), false);
        assert_eq!(reopened.is_dismissed("bot-b", "notion").unwrap(), true);
    });
}

/// ts: the file is private to the user
#[test]
fn the_dismissals_file_is_private_to_the_user() {
    with_dir(|dir| {
        let store = store_at(dir, None);
        store.dismiss("bot-a", "gmail").unwrap();
        let stat = fs::metadata(dir.join(BOT_CONNECTION_DISMISSALS_FILE)).unwrap();
        assert_eq!(stat.permissions().mode() & 0o777, 0o600);
    });
}

/// ts: malformed ids are refused
#[test]
fn malformed_dismissal_ids_are_refused() {
    with_dir(|dir| {
        let store = store_at(dir, None);
        assert!(store.dismiss("", "gmail").unwrap_err().to_string().contains("Bot"));
        assert!(store.dismiss("bot-a", "../x").unwrap_err().to_string().contains("connection"));
        assert!(store.dismiss(&"x".repeat(500), "gmail").unwrap_err().to_string().contains("Bot"));
        assert_eq!(store.is_dismissed("bot-a", "__proto__").unwrap(), false);
    });
}

/// ts: an unreadable file is kept intact instead of being overwritten
#[test]
fn an_unreadable_dismissals_file_is_kept_intact_instead_of_being_overwritten() {
    with_dir(|dir| {
        let file = dir.join(BOT_CONNECTION_DISMISSALS_FILE);
        fs::write(&file, "{ not json").unwrap();
        let store = store_at(dir, None);
        assert_eq!(store.is_dismissed("bot-a", "gmail").unwrap(), false);
        assert!(store.dismiss("bot-a", "gmail").is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ not json");
    });
}

/// ts: a file from a newer shape is read safely and never overwritten
#[test]
fn a_dismissals_file_from_a_newer_shape_is_read_safely_and_never_overwritten() {
    with_dir(|dir| {
        let file = dir.join(BOT_CONNECTION_DISMISSALS_FILE);
        let future = r#"{"version":2,"bots":{"bot-a":{"gmail":1}}}"#;
        fs::write(&file, future).unwrap();
        let store = store_at(dir, None);
        assert_eq!(store.is_dismissed("bot-a", "gmail").unwrap(), false);
        assert!(store.dismiss("bot-a", "notion").is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), future);
    });
}
