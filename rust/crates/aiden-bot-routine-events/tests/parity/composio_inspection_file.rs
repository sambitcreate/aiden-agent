//! port-of: main/services/bot-routine-events/composio-inspection-file.test.ts

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_bot_routine_events::composio_inspection_file::{COMPOSIO_INSPECTION_FILE, save_composio_watch_inspection};
use aiden_bot_routine_events::composio_settings_inspection::{
    COMPOSIO_SETTINGS_INSPECTION_FILE, save_composio_settings_inspection,
};
use aiden_bot_routine_events::connector_watch_composio_probe::ComposioWatchProbeResult;
use aiden_bot_routine_events::runtime_scope::{CheckFn, check_ok, check_sync};
use aiden_bots::issues::store::bot_directory_name;
use aiden_json::{Value, json};
use tempfile::TempDir;

fn result() -> ComposioWatchProbeResult {
    ComposioWatchProbeResult {
        available: false,
        checked_at: 1_700_000_000_000,
        status: "unavailable".to_owned(),
        code: "unsupported_meta_schema".to_owned(),
        private_proof: None,
    }
}

struct Fixture {
    _root: TempDir,
    profile: PathBuf,
    directory: PathBuf,
    file: PathBuf,
}

fn fixture() -> Fixture {
    let root = TempDir::new().unwrap();
    let profile = fs::canonicalize(root.path()).unwrap();
    let directory = profile.join("bots").join(bot_directory_name("bot-a").unwrap());
    fs::create_dir_all(&directory).unwrap();
    let file = directory.join(COMPOSIO_INSPECTION_FILE);
    Fixture { _root: root, profile, directory, file }
}

async fn save(f: &Fixture, result: &ComposioWatchProbeResult, current: &CheckFn) -> Result<(), String> {
    save_composio_watch_inspection(f.profile.to_str().unwrap(), "bot-a", result, current).await.map_err(|e| e.message)
}

fn listing(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// ts: inspection evidence is private, bounded, and survives reopening without retaining extra response fields
#[tokio::test]
async fn inspection_evidence_is_private_bounded_and_survives_reopening_without_retaining_extra_response_fields() {
    let f = fixture();
    let value = result();
    save(&f, &value, &check_ok()).await.unwrap();
    let contents = fs::read_to_string(&f.file).unwrap();
    assert!(!contents.contains("never-retain-this"));
    let parsed = aiden_json::parse(&contents).unwrap();
    let expected: Value = json!({
        "version": 1,
        "checkedAt": 1_700_000_000_000i64,
        "status": "unavailable",
        "code": "unsupported_meta_schema"
    });
    assert_eq!(parsed, expected);
    let mode = fs::metadata(&f.file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

/// ts: a late revoked inspection leaves the previous evidence intact and cleans staging files
#[tokio::test]
async fn a_late_revoked_inspection_leaves_the_previous_evidence_intact_and_cleans_staging_files() {
    let f = fixture();
    let value = result();
    save(&f, &value, &check_ok()).await.unwrap();
    let before = fs::read_to_string(&f.file).unwrap();
    let checks = AtomicUsize::new(0);
    let mut late = result();
    late.checked_at += 1;
    let revoked_at_third = check_sync(move || {
        if checks.fetch_add(1, Ordering::SeqCst) + 1 == 3 {
            return Err("Access revoked.".to_owned());
        }
        Ok(())
    });
    let error = save(&f, &late, &revoked_at_third).await.unwrap_err();
    assert_eq!(error, "Access revoked.");
    assert_eq!(fs::read_to_string(&f.file).unwrap(), before);
    assert_eq!(listing(&f.directory), vec![COMPOSIO_INSPECTION_FILE.to_owned()]);
}

/// ts: revocation during the final filesystem checks cannot publish a Bot's inspection
#[tokio::test]
async fn revocation_during_the_final_filesystem_checks_cannot_publish_a_bots_inspection() {
    let f = fixture();
    let value = result();
    save(&f, &value, &check_ok()).await.unwrap();
    let previous = fs::read_to_string(&f.file).unwrap();
    let mut late = result();
    late.checked_at += 1;
    // Access is still held when the final look at the folder starts and is gone when it ends. Only a
    // check after that look can refuse.
    let revoked = Arc::new(AtomicBool::new(false));
    let (seen, directory) = (revoked.clone(), f.directory.clone());
    let current = check_sync(move || {
        if seen.load(Ordering::SeqCst) {
            return Err("Access revoked.".to_owned());
        }
        if listing(&directory).iter().any(|name| name.ends_with(".tmp")) {
            seen.store(true, Ordering::SeqCst);
        }
        Ok(())
    });
    let error = save(&f, &late, &current).await.unwrap_err();
    assert!(revoked.load(Ordering::SeqCst));
    assert_eq!(error, "Access revoked.");
    assert_eq!(fs::read_to_string(&f.file).unwrap(), previous);
    assert_eq!(listing(&f.directory), vec![COMPOSIO_INSPECTION_FILE.to_owned()]);
}

/// ts: an inspection neither recreates a deleted Bot nor follows a replaced directory symlink
#[tokio::test]
async fn an_inspection_neither_recreates_a_deleted_bot_nor_follows_a_replaced_directory_symlink() {
    let f = fixture();
    fs::remove_dir_all(&f.directory).unwrap();
    let error =
        save_composio_watch_inspection(f.profile.to_str().unwrap(), "bot-a", &result(), &check_ok()).await.unwrap_err();
    assert_eq!(error.code.as_deref(), Some("ENOENT"));
    assert!(!f.directory.exists());
    let other = f.profile.join("other");
    fs::create_dir(&other).unwrap();
    std::os::unix::fs::symlink(&other, &f.directory).unwrap();
    let error = save(&f, &result(), &check_ok()).await.unwrap_err();
    assert!(error.contains("private directory"), "{error}");
    assert!(fs::read_dir(&other).unwrap().next().is_none());
}

/// ts: a slower earlier inspection cannot replace the latest diagnostic
#[tokio::test]
async fn a_slower_earlier_inspection_cannot_replace_the_latest_diagnostic() {
    let f = fixture();
    let mut latest = result();
    latest.checked_at += 2;
    save(&f, &latest, &check_ok()).await.unwrap();
    let before = fs::read_to_string(&f.file).unwrap();
    save(
        &f,
        &{
            let mut earlier = result();
            earlier.checked_at += 1;
            earlier.code = "inspection_failed".to_owned();
            earlier
        },
        &check_ok(),
    )
    .await
    .unwrap();
    assert_eq!(fs::read_to_string(&f.file).unwrap(), before);
    assert_eq!(listing(&f.directory), vec![COMPOSIO_INSPECTION_FILE.to_owned()]);
}

/// ts: corrupt or newer-version diagnostics are preserved instead of overwritten
#[tokio::test]
async fn corrupt_or_newer_version_diagnostics_are_preserved_instead_of_overwritten() {
    let f = fixture();
    let existing_cases = vec![
        "{ torn".to_owned(),
        aiden_json::to_string(&json!({ "version": 2, "checkedAt": 1_700_000_000_000i64 })),
        aiden_json::to_string(&json!({
            "version": 1,
            "checkedAt": 1_700_000_000_000i64,
            "status": "inspected",
            "code": "private-unknown-code"
        })),
        "x".repeat(32 * 1024 + 1),
    ];
    for existing in existing_cases {
        fs::write(&f.file, &existing).unwrap();
        let mut later = result();
        later.checked_at += 1;
        assert!(save(&f, &later, &check_ok()).await.is_err());
        assert_eq!(fs::read_to_string(&f.file).unwrap(), existing);
        assert_eq!(listing(&f.directory), vec![COMPOSIO_INSPECTION_FILE.to_owned()]);
    }
}

/// `ALLOWED_KEYS` in main/services/bot-routine-events/composio-diagnostic-storage.ts: a Settings record
/// with a field this version does not know is a newer Aiden's.
#[tokio::test]
async fn a_settings_record_with_unknown_fields_is_left_as_it_is() {
    let f = fixture();
    let file = f.directory.join(COMPOSIO_SETTINGS_INSPECTION_FILE);
    for more in [r#""account":"a""#, r#""privateProof":["a"]"#] {
        let record =
            format!(r#"{{"version":1,"checkedAt":2,"status":"unavailable","code":"unsupported_meta_schema",{more}}}"#);
        fs::write(&file, &record).unwrap();
        let directory = f.directory.to_str().unwrap();
        assert!(save_composio_settings_inspection(directory, &result(), &check_ok()).await.is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), record);
    }
}
