//! The debug write guard (master plan 4.7): every profile path the app writes is one
//! `WriteAllowlist::desktop()` grants.

use std::path::Path;

use crate::app::{App, AppPaths};

/// Panics in debug builds when `path` is a profile file the desktop app may not write.
pub fn check(path: &Path, paths: &AppPaths) {
    debug_assert!(
        App::allowlist().check(path, &paths.user_data, &paths.config_dir).is_writable(),
        "the desktop app may not write {}",
        path.display()
    );
}
