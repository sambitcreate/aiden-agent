//! Launch: the environment is read once into an [`EnvSnapshot`], the profile resolved and
//! bootstrapped, and the single-writer lease taken before any profile file is opened.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::{EnvSnapshot, Platform, RandomIds, SystemClock};
pub use aiden_profile::ProfileLease;
use aiden_profile::RuntimeProfileInput;

use crate::app::{AppPaths, LaunchEnv};

/// The variables the launch reads (and nothing else).
pub const ENV_NAMES: [&str; 16] = [
    "HOME",
    "XDG_CONFIG_HOME",
    "AIDEN_CONFIG_DIR",
    "AIDEN_RUNTIME_PROFILE",
    "AIDEN_DISABLE_PRODUCTION_DIAGNOSTICS",
    "AIDEN_DISABLE_RENDERER_DIAGNOSTICS",
    "PATH",
    "LANG",
    "SHELL",
    "USER",
    // The Apple Foundation Models helper's environment (`HELPER_ENV_NAMES`).
    "LC_ALL",
    "TMPDIR",
    "__CF_USER_TEXT_ENCODING",
    // Pi's loopback callback bind host for ChatGPT / Codex OAuth.
    "PI_OAUTH_CALLBACK_HOST",
    // Linux AppImage runtime mount/path facts (`app-updater-linux.ts`).
    "APPIMAGE",
    "APPDIR",
];

/// The desktop's own arguments (Rune's tooling flags are parsed by Rune).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopArgs {
    /// `--version`.
    pub version: bool,
    /// `--profile-dir <dir>`: a whole profile (userData and `.aiden`) under `dir`; tests and
    /// offscreen renders only.
    pub profile_dir: Option<PathBuf>,
}

/// Parses `argv` (program name first).
pub fn parse_args(argv: &[String]) -> DesktopArgs {
    let mut out = DesktopArgs {
        version: crate::core::desktop_cli::desktop_version_requested(argv, false),
        ..DesktopArgs::default()
    };
    let mut it = argv.iter().skip(1);
    while let Some(arg) = it.next() {
        if arg == "--profile-dir" {
            out.profile_dir = it.next().map(PathBuf::from);
        } else if let Some(dir) = arg.strip_prefix("--profile-dir=") {
            out.profile_dir = Some(PathBuf::from(dir));
        }
    }
    out
}

/// The paths of a test profile rooted at `dir`.
pub fn test_profile(dir: &Path) -> AppPaths {
    AppPaths { user_data: dir.join("userData"), config_dir: dir.join("aiden"), home: dir.join("home") }
}

/// Electron's `app.isPackaged`, the value `configureRuntimeProfile` hands `resolveRuntimeProfile`,
/// from the same `aiden-profile` check the Dock badge narrows (`isPackagedRuntime`): a release
/// build, and on macOS one inside a `.app` bundle. A release binary run outside a macOS `.app`
/// therefore gets the development profile (and no badge), never the production profile.
fn is_packaged_build(platform: Platform) -> bool {
    let exe = std::env::current_exe().ok();
    aiden_profile::is_packaged_build_for(platform, exe.as_deref(), cfg!(debug_assertions))
}

/// Resolves the real profile from the environment.
pub fn resolve_paths(env: &EnvSnapshot, platform: Platform) -> Result<AppPaths, String> {
    let home = aiden_profile::home_dir(env).ok_or("HOME is not set.")?;
    let app_data = aiden_profile::electron_app_data(platform, env, &home);
    let profile = aiden_profile::resolve_runtime_profile(&RuntimeProfileInput {
        app_data_path: &app_data,
        explicit_user_data_path: None,
        home_path: &home,
        // Electron's `app.isPackaged`, shared with the Dock badge: a release build, and on macOS
        // one inside a `.app` bundle (`aiden-profile`'s `runtime_mode`).
        is_packaged: is_packaged_build(platform),
        environment: env,
    })
    .map_err(|e| e.to_string())?;
    Ok(AppPaths { user_data: profile.user_data_path, config_dir: profile.config_dir, home })
}

/// Creates the profile folders (0700).
pub fn bootstrap(paths: &AppPaths) -> Result<(), String> {
    for dir in [&paths.user_data, &paths.config_dir, &paths.home] {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The launch environment for the running app.
pub fn launch_env(env: &EnvSnapshot, platform: Platform, viewport: (f32, f32)) -> LaunchEnv {
    let child_env = aiden_tools::bounded_shell::agent_run_command_env(env);
    LaunchEnv {
        platform,
        env_snapshot: env.clone(),
        clock: Arc::new(SystemClock::new()),
        ids: Arc::new(RandomIds),
        child_env,
        dark: false,
        viewport,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        opener: Arc::new(crate::links::SystemOpener),
        redirect: None,
        transcript_image_allow_address: None,
    }
}

/// Takes the profile lease; another Aiden (Electron or Rust) holding it refuses the launch.
pub fn take_lease(paths: &AppPaths) -> Result<ProfileLease, String> {
    ProfileLease::acquire(&paths.user_data).map_err(|e| e.to_string())
}
