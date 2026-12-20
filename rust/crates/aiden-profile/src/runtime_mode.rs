//! `main/runtime-mode.ts` / `main/runtime-mode-core.ts`: whether this process is a packaged
//! production build, the single answer the launch profile and the Dock badge both read.
//!
//! Electron's `app.isPackaged` is true when the binary runs from an installed application bundle
//! (a `*.app/Contents/MacOS/<bin>` on macOS). A Rust build has no Electron, so the faithful
//! equivalent is a release build (`!debug_assertions`) running from a macOS `.app` bundle; on
//! Linux, where a standalone binary has no standard bundle layout, the release build alone is the
//! equivalent. Windows and other hosts (`Platform::Other`) are unsupported for v1.0 and never
//! report as packaged. `isPackagedRuntime` is that value narrowed by `isDevelopmentRuntime`
//! (`AIDEN_RUNTIME_PROFILE=development` never counts as packaged).

use std::path::Path;

use aiden_core::{EnvSnapshot, Platform};

/// Whether `exe` lives inside a macOS `.app` bundle (`*.app/Contents/MacOS/<bin>`).
fn is_macos_app_bundle(exe: Option<&Path>) -> bool {
    let Some(path) = exe else {
        return false;
    };
    let Some(macos_dir) = path.parent() else {
        return false;
    };
    let Some(contents_dir) = macos_dir.parent() else {
        return false;
    };
    let Some(bundle_dir) = contents_dir.parent() else {
        return false;
    };
    macos_dir.file_name().and_then(|n| n.to_str()) == Some("MacOS")
        && contents_dir.file_name().and_then(|n| n.to_str()) == Some("Contents")
        && bundle_dir.extension().and_then(|e| e.to_str()) == Some("app")
}

/// `app.isPackaged` for a Rust build: a release binary on a supported host (macOS `.app` bundle or
/// Linux release binary). Unsupported hosts (`Platform::Other`, including Windows) are never
/// packaged.
///
/// This is the value [`crate::resolve_runtime_profile`] takes as `isPackaged`.
#[must_use]
pub fn is_packaged_build_for(platform: Platform, exe: Option<&Path>, debug_assertions: bool) -> bool {
    match platform {
        Platform::MacOs => !debug_assertions && is_macos_app_bundle(exe),
        Platform::Linux => !debug_assertions,
        Platform::Other => false,
    }
}

/// Pure helper for [`is_packaged_runtime`] (TS `main/runtime-mode.ts` `isPackagedRuntime`):
/// `app.isPackaged && !isDevelopmentRuntime(process.env, app.isPackaged)`.
#[must_use]
pub fn is_packaged_runtime_for(
    env: &EnvSnapshot,
    platform: Platform,
    exe: Option<&Path>,
    debug_assertions: bool,
) -> bool {
    let is_packaged = is_packaged_build_for(platform, exe, debug_assertions);
    is_packaged && !crate::runtime::is_development_runtime(env, is_packaged)
}

/// `main/runtime-mode.ts` `isPackagedRuntime()` for this process: a packaged production build that
/// owns the OS Dock / launcher badge and the production profile.
#[must_use]
pub fn is_packaged_runtime(env: &EnvSnapshot) -> bool {
    let exe = std::env::current_exe().ok();
    is_packaged_runtime_for(env, Platform::current(), exe.as_deref(), cfg!(debug_assertions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_packaged_requires_release_bundle_and_non_development_profile() {
        let env = EnvSnapshot::from_pairs::<&str, &str>([]);
        let bundle = Path::new("/Applications/Aiden.app/Contents/MacOS/aiden-desktop");
        let loose = Path::new("/Users/dev/aiden/rust/target/release/aiden-desktop");

        assert!(is_packaged_runtime_for(&env, Platform::MacOs, Some(bundle), false));
        assert!(!is_packaged_runtime_for(&env, Platform::MacOs, Some(bundle), true));
        assert!(!is_packaged_runtime_for(&env, Platform::MacOs, Some(loose), false));
        assert!(!is_packaged_runtime_for(&env, Platform::MacOs, None, false));

        // `AIDEN_RUNTIME_PROFILE=development` turns off packaged runtime even inside a release bundle.
        let dev_env = EnvSnapshot::from_pairs([("AIDEN_RUNTIME_PROFILE", "development")]);
        assert!(!is_packaged_runtime_for(&dev_env, Platform::MacOs, Some(bundle), false));

        // `AIDEN_RUNTIME_PROFILE=production` never upgrades an unpackaged binary to packaged.
        let prod_env = EnvSnapshot::from_pairs([("AIDEN_RUNTIME_PROFILE", "production")]);
        assert!(!is_packaged_runtime_for(&prod_env, Platform::MacOs, Some(loose), false));
        assert!(is_packaged_runtime_for(&prod_env, Platform::MacOs, Some(bundle), false));
    }

    #[test]
    fn linux_packaged_matches_release_build_and_respects_development_profile() {
        let env = EnvSnapshot::from_pairs::<&str, &str>([]);
        assert!(is_packaged_runtime_for(&env, Platform::Linux, None, false));
        assert!(!is_packaged_runtime_for(&env, Platform::Linux, None, true));

        let dev_env = EnvSnapshot::from_pairs([("AIDEN_RUNTIME_PROFILE", "development")]);
        assert!(!is_packaged_runtime_for(&dev_env, Platform::Linux, None, false));
    }

    /// A loose release binary on macOS is unpackaged for both the launch profile and the badge:
    /// the two used to disagree (the profile said production, the badge said unpackaged).
    #[test]
    fn a_loose_release_binary_is_unpackaged_for_the_profile_and_the_badge_alike() {
        let env = EnvSnapshot::from_pairs::<&str, &str>([]);
        let loose = Path::new("/Users/dev/aiden/rust/target/release/aiden-desktop");
        let packaged = is_packaged_build_for(Platform::MacOs, Some(loose), false);
        assert!(!packaged, "a release binary outside a .app is not packaged");
        assert_eq!(is_packaged_runtime_for(&env, Platform::MacOs, Some(loose), false), packaged);
        let bundle = Path::new("/Applications/Aiden.app/Contents/MacOS/aiden-desktop");
        assert!(is_packaged_build_for(Platform::MacOs, Some(bundle), false));
        assert!(is_packaged_runtime_for(&env, Platform::MacOs, Some(bundle), false));
    }

    #[test]
    fn unsupported_other_platform_is_never_packaged() {
        let env = EnvSnapshot::from_pairs::<&str, &str>([]);
        let prod_env = EnvSnapshot::from_pairs([("AIDEN_RUNTIME_PROFILE", "production")]);
        let bundle = Path::new("/Applications/Aiden.app/Contents/MacOS/aiden-desktop");

        assert!(!is_packaged_build_for(Platform::Other, None, false));
        assert!(!is_packaged_build_for(Platform::Other, Some(bundle), false));
        assert!(!is_packaged_runtime_for(&env, Platform::Other, None, false));
        assert!(!is_packaged_runtime_for(&prod_env, Platform::Other, Some(bundle), false));
    }
}
