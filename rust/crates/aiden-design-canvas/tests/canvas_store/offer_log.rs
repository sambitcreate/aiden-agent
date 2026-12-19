//! port-of: main/services/design-canvas/offer-log.test.ts

use std::sync::Arc;

use aiden_design_canvas::canvas_store::{OfferLog, OfferLogOptions, hmac_sha256_hex};
use aiden_json::{Object, Value, json};
use pretty_assertions::assert_eq;

/// ts: a key is claimed once per run, settle(true) persists it and settle(false) releases it
#[tokio::test]
async fn key_claimed_once_per_run_settle_persists_or_releases() {
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("offers.json");
    let file_c = file_path.clone();
    let log = OfferLog::new(OfferLogOptions {
        file: Arc::new(move || file_c.clone()),
        now: Some(Arc::new(|| 5)),
        on_save_error: None,
    });
    let key = log.key_for(&["/work/space", "apps/web"]).await;
    assert_eq!(key.len(), 64);
    assert!(key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert_ne!(key, log.key_for(&["/work/space", "apps/admin"]).await);
    assert_ne!(key, log.key_for(&["/work/spaceapps/web"]).await);

    assert!(log.claim(&key).await);
    assert!(!log.claim(&key).await, "not twice in one run");
    log.settle(&key, false).await;
    assert!(log.claim(&key).await, "released by an undelivered turn");
    log.settle(&key, true).await;
    assert!(!log.claim(&key).await);

    let later = OfferLog::new(OfferLogOptions::for_file(file_path.clone()));
    assert!(!later.claim(&later.key_for(&["/work/space", "apps/web"]).await).await, "still logged after a restart");
    assert!(later.claim(&later.key_for(&["/work/space", "apps/admin"]).await).await);

    let text = std::fs::read_to_string(&file_path).unwrap();
    assert!(!text.contains("work") && !text.contains("apps"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let key_mode = std::fs::metadata(dir.path().join("offers.json.key")).unwrap().permissions().mode() & 0o777;
        assert_eq!(key_mode, 0o600, "HMAC key file must be created with 0600 permissions");
    }
}

/// ts: a log in the shape v1's design-system offers wrote reads unchanged
#[tokio::test]
async fn v1_design_system_offers_shape_reads_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("design-system-offers.json");
    let secret = [0x42u8; 32];
    let secret_hex = secret.iter().map(|b| format!("{b:02x}")).collect::<String>();
    std::fs::write(dir.path().join("design-system-offers.json.key"), format!("{secret_hex}\n")).unwrap();
    let folder = dir.path().join("some-workspace").to_string_lossy().into_owned();
    let logged = hmac_sha256_hex(&secret, folder.as_bytes());
    let initial = json!({ "version": 2, "offered": { logged.clone(): 1000 } });
    std::fs::write(&file, aiden_json::to_string(&initial)).unwrap();

    let file_c = file.clone();
    let log = OfferLog::new(OfferLogOptions {
        file: Arc::new(move || file_c.clone()),
        now: Some(Arc::new(|| 2_000)),
        on_save_error: None,
    });
    assert_eq!(log.key_for(&[&folder]).await, logged);
    assert!(!log.claim(&logged).await);
    let other_folder = dir.path().join("other").to_string_lossy().into_owned();
    let other = log.key_for(&[&other_folder]).await;
    assert!(log.claim(&other).await);
    log.settle(&other, true).await;

    let saved = aiden_json::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved, json!({ "version": 2, "offered": { logged: 1000, other: 2000 } }));
}

/// ts: an unreadable key file gives a run-only key
#[tokio::test]
async fn unreadable_key_file_gives_run_only_key() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("offers.json");
    // Key file path is a directory, so it can be neither read nor written.
    std::fs::create_dir(dir.path().join("offers.json.key")).unwrap();
    let log = OfferLog::new(OfferLogOptions::for_file(file.clone()));
    let key = log.key_for(&["/work/space"]).await;
    assert!(log.claim(&key).await);
    log.settle(&key, true).await;
    assert!(!log.claim(&key).await);

    let next = OfferLog::new(OfferLogOptions::for_file(file));
    let next_key = next.key_for(&["/work/space"]).await;
    assert_ne!(next_key, key);
    assert!(next.claim(&next_key).await);
}

/// ts: 1 000 entries are kept, oldest out
#[tokio::test]
async fn one_thousand_entries_kept_oldest_out() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("offers.json");
    let mut offered = Object::new();
    for index in 0..1_000usize {
        let k = format!("{index:064x}");
        offered.insert(k.as_str(), Value::Number((index + 1) as f64));
    }
    let mut root = Object::new();
    root.insert("version", Value::from(2u32));
    root.insert("offered", Value::Object(offered));
    std::fs::write(&file, aiden_json::to_string(&Value::Object(root))).unwrap();

    let file_c = file.clone();
    let log = OfferLog::new(OfferLogOptions {
        file: Arc::new(move || file_c.clone()),
        now: Some(Arc::new(|| 10_000)),
        on_save_error: None,
    });
    let key = log.key_for(&["/new"]).await;
    assert!(log.claim(&key).await);
    log.settle(&key, true).await;

    let saved = aiden_json::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let offered_saved = saved.as_object().unwrap().get("offered").unwrap().as_object().unwrap();
    assert_eq!(offered_saved.len(), 1_000);
    assert_eq!(offered_saved.get(&key).and_then(Value::as_f64), Some(10_000.0));
    assert!(offered_saved.get(&"0".repeat(64)).is_none(), "the oldest entry went out");
}
