//! Delete-only cleanup of retired v1 design-system offer leftovers in `userData`
//! (`main/services/design-canvas/retired-design-system-offers.ts`).

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::canvas_store::store::BoxFuture;

/// Retired offer files stored in `userData`: the log and its sibling HMAC key.
pub const RETIRED_DESIGN_SYSTEM_OFFER_FILES: &[&str] = &["design-system-offers.json", "design-system-offers.json.key"];

/// Custom file removal hook for testing failure isolation.
pub type RemoveFileFn = Arc<dyn Fn(PathBuf) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// Failure notification callback (diagnostics can never fail cleanup).
pub type FailureCallback = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Options for [`clean_up_retired_design_system_offers`].
#[derive(Default)]
pub struct RetiredOffersCleanupOptions {
    /// Optional custom file removal implementation (defaults to force-removing regular files).
    pub remove_file: Option<RemoveFileFn>,
    /// Optional diagnostic callback invoked on each failed file removal.
    pub on_failure: Option<FailureCallback>,
}

/// Removes the retired v1 design-system offer log and key from `user_data_dir`.
///
/// Missing files count as removed. Never returns an error; returns the list of file names that
/// could not be removed.
pub async fn clean_up_retired_design_system_offers(
    user_data_dir: Option<&Path>,
    options: RetiredOffersCleanupOptions,
) -> Vec<String> {
    let Some(directory) = user_data_dir else {
        if let Some(ref on_failure) = options.on_failure {
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                on_failure("userData", "userData directory unavailable");
            })));
        }
        return vec!["userData".to_owned()];
    };

    let remove_file: RemoveFileFn = options.remove_file.unwrap_or_else(|| {
        Arc::new(|file_path: PathBuf| {
            Box::pin(async move {
                match tokio::fs::remove_file(&file_path).await {
                    Ok(()) => Ok(()),
                    Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(()),
                    Err(e) => Err(e.to_string()),
                }
            })
        })
    });

    let mut failed = Vec::new();
    for &name in RETIRED_DESIGN_SYSTEM_OFFER_FILES {
        let target = directory.join(name);
        if let Err(err) = remove_file(target).await {
            failed.push(name.to_owned());
            if let Some(ref on_failure) = options.on_failure {
                drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    on_failure(name, &err);
                })));
            }
        }
    }
    failed
}
