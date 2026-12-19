//! port-of: main/services/design-canvas/retired-design-system-offers.test.ts

use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_store::{RetiredOffersCleanupOptions, clean_up_retired_design_system_offers};
use pretty_assertions::assert_eq;

fn sorted_dir_names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// ts: the old offers log and key are removed, a missing file is fine, and nothing else in userData is touched
#[tokio::test]
async fn old_offers_log_and_key_removed_and_nothing_else_touched() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("design-system-offers.json"), r#"{"version":1,"offered":{}}"#).unwrap();
    std::fs::write(dir.path().join("design-system-offers.json.key"), "secret").unwrap();
    std::fs::write(dir.path().join("design-md-offers.json"), "{}").unwrap();
    std::fs::write(dir.path().join("design-md-offers.json.key"), "kept").unwrap();
    std::fs::create_dir(dir.path().join("design-system-offers.json.d")).unwrap();

    assert_eq!(
        clean_up_retired_design_system_offers(Some(dir.path()), RetiredOffersCleanupOptions::default()).await,
        Vec::<String>::new(),
    );
    assert_eq!(
        sorted_dir_names(dir.path()),
        vec!["design-md-offers.json", "design-md-offers.json.key", "design-system-offers.json.d"],
    );
    assert_eq!(std::fs::read_to_string(dir.path().join("design-md-offers.json.key")).unwrap(), "kept");

    // Again, with nothing left to remove.
    assert_eq!(
        clean_up_retired_design_system_offers(Some(dir.path()), RetiredOffersCleanupOptions::default()).await,
        Vec::<String>::new(),
    );
}

/// ts: a failed removal is reported and the other file still goes; it never rejects
#[tokio::test]
async fn failed_removal_reported_and_other_file_still_removed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("design-system-offers.json.key"), "secret").unwrap();
    let failures: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let failures_c = Arc::clone(&failures);
    let failed = clean_up_retired_design_system_offers(
        Some(dir.path()),
        RetiredOffersCleanupOptions {
            remove_file: Some(Arc::new(|file_path| {
                Box::pin(async move {
                    if file_path.to_string_lossy().ends_with(".json") {
                        return Err("EBUSY: busy".to_owned());
                    }
                    let _ = tokio::fs::remove_file(&file_path).await;
                    Ok(())
                })
            })),
            on_failure: Some(Arc::new(move |file, _err| {
                failures_c.lock().unwrap().push(file.to_owned());
            })),
        },
    )
    .await;
    assert_eq!(failed, vec!["design-system-offers.json"]);
    assert_eq!(*failures.lock().unwrap(), vec!["design-system-offers.json"]);
    assert_eq!(sorted_dir_names(dir.path()), Vec::<String>::new());
}
