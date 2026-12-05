//! Runtime profile resolution (`main/runtime-profile-core.ts`, `main/runtime-mode-core.ts`,
//! `main/services/aiden-config-dir.ts`) and directory bootstrap (`main/runtime-profile.ts`).

use std::fs::DirBuilder;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use aiden_core::{EnvSnapshot, Platform};
use aiden_fs::private::resolve_lexically;
use serde::Serialize;

/// `AIDEN_RUNTIME_PROFILE`.
pub const AIDEN_RUNTIME_PROFILE_ENV: &str = "AIDEN_RUNTIME_PROFILE";
/// `AIDEN_CONFIG_DIR`.
pub const AIDEN_CONFIG_DIR_ENV: &str = "AIDEN_CONFIG_DIR";
/// `AIDEN_DEV_GLOBAL_SHORTCUTS`.
pub const AIDEN_DEV_GLOBAL_SHORTCUTS_ENV: &str = "AIDEN_DEV_GLOBAL_SHORTCUTS";
/// Basename of the portable root inside a home directory.
pub const AIDEN_DIR_NAME: &str = ".aiden";
/// The production app name, and so the userData folder name.
pub const PRODUCTION_APP_NAME: &str = "Aiden Agent";
/// The development app name.
pub const DEVELOPMENT_APP_NAME: &str = "Aiden Agent Dev";

/// A profile that cannot be resolved. Messages are the TS messages verbatim.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ProfileError(pub String);

/// `RuntimeProfileId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeProfileId {
    /// Packaged builds.
    Production,
    /// Unpackaged builds.
    Development,
}

impl RuntimeProfileId {
    /// The `AIDEN_RUNTIME_PROFILE` value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Development => "development",
        }
    }
}

/// `RuntimeProfile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeProfile {
    /// Which profile.
    pub id: RuntimeProfileId,
    /// `Aiden Agent` or `Aiden Agent Dev`.
    pub app_name: String,
    /// Electron's userData.
    pub user_data_path: PathBuf,
    /// Electron's sessionData (the same folder).
    pub session_data_path: PathBuf,
    /// `<userData>/logs`.
    pub logs_path: PathBuf,
    /// `<userData>/Crashpad`.
    pub crash_dumps_path: PathBuf,
    /// The portable root (`~/.aiden`, `~/.aiden-dev`, or `AIDEN_CONFIG_DIR`).
    pub config_dir: PathBuf,
    /// Whether global shortcuts register.
    pub global_shortcuts_enabled: bool,
    /// Whether the updater runs.
    pub updates_enabled: bool,
}

/// `RuntimeProfileInput`.
#[derive(Debug, Clone)]
pub struct RuntimeProfileInput<'a> {
    /// Electron's `app.getPath("appData")`.
    pub app_data_path: &'a Path,
    /// The `--user-data-dir` switch value, when present.
    pub explicit_user_data_path: Option<&'a str>,
    /// The home directory.
    pub home_path: &'a Path,
    /// Whether this is a packaged (release) build.
    pub is_packaged: bool,
    /// The process environment, read once by the app.
    pub environment: &'a EnvSnapshot,
}

fn json_string(value: &str) -> String {
    aiden_json::to_string(&aiden_json::Value::from(value))
}

fn trimmed<'e>(env: &'e EnvSnapshot, name: &str) -> Option<&'e str> {
    env.get(name).map(aiden_shared::js::trim)
}

fn explicit_profile(env: &EnvSnapshot) -> Result<Option<RuntimeProfileId>, ProfileError> {
    match trimmed(env, AIDEN_RUNTIME_PROFILE_ENV) {
        None | Some("") => Ok(None),
        Some("production") => Ok(Some(RuntimeProfileId::Production)),
        Some("development") => Ok(Some(RuntimeProfileId::Development)),
        Some(other) => Err(ProfileError(format!(
            "{AIDEN_RUNTIME_PROFILE_ENV} must be \"production\" or \"development\"; received {}.",
            json_string(other)
        ))),
    }
}

fn absolute_override(env: &EnvSnapshot) -> Result<Option<PathBuf>, ProfileError> {
    match trimmed(env, AIDEN_CONFIG_DIR_ENV) {
        None | Some("") => Ok(None),
        Some(value) if !Path::new(value).is_absolute() => Err(ProfileError(format!(
            "{AIDEN_CONFIG_DIR_ENV} must be an absolute path; received {}.",
            json_string(value)
        ))),
        Some(value) => Ok(Some(resolve_lexically(Path::new(value), Path::new("/")))),
    }
}

/// `aidenConfigDir`: `$AIDEN_CONFIG_DIR` (absolute, normalized), else `<home>/.aiden`.
pub fn aiden_config_dir(env: &EnvSnapshot, home: &Path) -> Result<PathBuf, ProfileError> {
    Ok(absolute_override(env)?.unwrap_or_else(|| home.join(AIDEN_DIR_NAME)))
}

/// `isDevelopmentRuntime`.
pub fn is_development_runtime(env: &EnvSnapshot, is_packaged: bool) -> bool {
    match trimmed(env, AIDEN_RUNTIME_PROFILE_ENV) {
        Some("development") => true,
        Some("production") => false,
        _ => !is_packaged,
    }
}

/// `resolveRuntimeProfile`.
pub fn resolve_runtime_profile(input: &RuntimeProfileInput<'_>) -> Result<RuntimeProfile, ProfileError> {
    let env = input.environment;
    let id = explicit_profile(env)?.unwrap_or(if input.is_packaged {
        RuntimeProfileId::Production
    } else {
        RuntimeProfileId::Development
    });
    let app_name = match id {
        RuntimeProfileId::Development => DEVELOPMENT_APP_NAME,
        RuntimeProfileId::Production => PRODUCTION_APP_NAME,
    };
    let user_data_path = match input.explicit_user_data_path {
        Some(raw) => {
            let explicit = aiden_shared::js::trim(raw);
            if explicit.is_empty() {
                return Err(ProfileError("Electron's explicit user-data directory cannot be empty.".into()));
            }
            if !Path::new(explicit).is_absolute() {
                return Err(ProfileError(format!(
                    "Electron's explicit user-data directory must be absolute; received {}.",
                    json_string(explicit)
                )));
            }
            resolve_lexically(Path::new(explicit), Path::new("/"))
        }
        None => input.app_data_path.join(app_name),
    };
    let config_dir = match absolute_override(env)? {
        Some(dir) => dir,
        None => input.home_path.join(match id {
            RuntimeProfileId::Development => ".aiden-dev",
            RuntimeProfileId::Production => AIDEN_DIR_NAME,
        }),
    };
    Ok(RuntimeProfile {
        id,
        app_name: app_name.to_owned(),
        session_data_path: user_data_path.clone(),
        logs_path: user_data_path.join("logs"),
        crash_dumps_path: user_data_path.join("Crashpad"),
        user_data_path,
        config_dir,
        global_shortcuts_enabled: id == RuntimeProfileId::Production
            || trimmed(env, AIDEN_DEV_GLOBAL_SHORTCUTS_ENV) == Some("1"),
        updates_enabled: id == RuntimeProfileId::Production,
    })
}

/// Electron's `app.getPath("home")`: `$HOME`.
pub fn home_dir(env: &EnvSnapshot) -> Option<PathBuf> {
    env.non_empty("HOME").map(PathBuf::from)
}

/// Electron's `app.getPath("appData")`: `~/Library/Application Support` on macOS,
/// `$XDG_CONFIG_HOME` (absolute) else `~/.config` on Linux.
pub fn electron_app_data(platform: Platform, env: &EnvSnapshot, home: &Path) -> PathBuf {
    match platform {
        Platform::MacOs => home.join("Library").join("Application Support"),
        _ => match env.non_empty("XDG_CONFIG_HOME") {
            Some(xdg) if Path::new(xdg).is_absolute() => PathBuf::from(xdg),
            _ => home.join(".config"),
        },
    }
}

/// What `configureRuntimeProfile` creates and exports, for the app to apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bootstrapped {
    /// The resolved profile.
    pub profile: RuntimeProfile,
    /// Variables child processes inherit (`AIDEN_RUNTIME_PROFILE`, `AIDEN_CONFIG_DIR`).
    pub child_env: Vec<(&'static str, String)>,
}

/// `configureRuntimeProfile` minus Electron: create userData, sessionData, logs, Crashpad and
/// the portable root with mode 0700 (recursive, like `mkdirSync`; existing folders keep their
/// mode), and report the environment children must inherit.
pub fn bootstrap(profile: RuntimeProfile) -> io::Result<Bootstrapped> {
    let mut seen: Vec<&Path> = Vec::new();
    for directory in [
        profile.user_data_path.as_path(),
        profile.session_data_path.as_path(),
        profile.logs_path.as_path(),
        profile.crash_dumps_path.as_path(),
        profile.config_dir.as_path(),
    ] {
        if seen.contains(&directory) {
            continue;
        }
        seen.push(directory);
        DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
    }
    let child_env = vec![
        (AIDEN_RUNTIME_PROFILE_ENV, profile.id.as_str().to_owned()),
        (AIDEN_CONFIG_DIR_ENV, profile.config_dir.to_string_lossy().into_owned()),
    ];
    Ok(Bootstrapped { profile, child_env })
}
