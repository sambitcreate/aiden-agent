//! The browser of the Electron app on the same profile (`session.fromPartition` in
//! `main/services/browser/service.ts`).

use std::path::Path;

use super::{BrowserImportSource, ImportEngine, source_id};
use crate::core_helpers::browser_partition;

/// What the source list calls the Electron app.
pub const PREVIOUS_AIDEN: &str = "Previous Aiden";

/// The cookies Electron kept for the browser profile `profile_id`, shown as `name`. Looks at names
/// only, like [`super::browser_import_sources`].
#[must_use]
pub fn electron_browser_source(user_data: &Path, profile_id: &str, name: &str) -> Option<BrowserImportSource> {
    let partition = browser_partition(profile_id, false);
    let folder = user_data.join("Partitions").join(partition.strip_prefix("persist:")?);
    let file =
        [folder.join("Network").join("Cookies"), folder.join("Cookies")].into_iter().find(|file| file.is_file())?;
    Some(BrowserImportSource {
        id: source_id(PREVIOUS_AIDEN, &file),
        browser: PREVIOUS_AIDEN.to_owned(),
        profile: name.to_owned(),
        path: file.to_string_lossy().into_owned(),
        // Only one of the two apps runs on a profile at a time.
        running: false,
        engine: ImportEngine::Chromium,
    })
}
