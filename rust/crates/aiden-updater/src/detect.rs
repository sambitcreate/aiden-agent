//! Desktop packaged-runtime detection for the updater (`main/runtime-mode.ts`,
//! `main/services/app-updater.ts:149-169`).
//!
//! Resolves `is_packaged`, `RuntimeProfile`, `resources_path` (`Contents/Resources` on macOS
//! `.app` bundles, `<install_dir>/resources` on Linux packages), `app-update.yml` presence, and
//! Linux AppImage / DEB / RPM eligibility from real filesystem & snapshot facts. Source and dev
//! builds always resolve to `should_enable_app_updates == false` and make zero update requests.

use std::path::{Path, PathBuf};

use aiden_core::Platform;

#[cfg(unix)]
use crate::linux::{self, LinuxAppImageUpdateRuntime};
#[cfg(unix)]
use crate::linux_package::{self, LinuxPackageInstall, LinuxPackageTools, LinuxPackageUpdateRuntime};
use crate::{AppUpdaterEnvironment, RuntimeProfile};

/// Maximum `app-update.yml` size accepted before failing closed (64 KiB, matching Linux engines).
pub const MAX_APP_UPDATE_CONFIG_BYTES: u64 = 65_536;

/// Inputs captured once at launch (or constructed in tests) to detect packaged update eligibility.
#[derive(Debug, Clone)]
pub struct DesktopRuntimeProbe {
    /// Host platform.
    pub platform: Platform,
    /// Host CPU architecture (`arm64` / `x64`).
    pub arch: String,
    /// Path to the running desktop executable (`std::env::current_exe()`).
    pub executable_path: PathBuf,
    /// Whether this binary was compiled with `cfg!(debug_assertions)`.
    pub debug_assertions: bool,
    /// `AIDEN_RUNTIME_PROFILE` from the launch `EnvSnapshot`.
    pub runtime_profile_env: Option<String>,
    /// `APPIMAGE` from the launch `EnvSnapshot`.
    pub app_image: Option<PathBuf>,
    /// `APPDIR` from the launch `EnvSnapshot`.
    pub app_dir: Option<PathBuf>,
    /// Optional `/proc/self/mountinfo` override (tests only; `None` reads `/proc/self/mountinfo`).
    pub mount_info: Option<String>,
    /// Effective uid of the running process (on Unix).
    pub uid: Option<u32>,
    /// Optional Linux package tool path override (tests only).
    #[cfg(unix)]
    pub linux_tools: Option<LinuxPackageTools>,
    /// Optional dpkg info dir override (tests only).
    #[cfg(unix)]
    pub dpkg_info_dir: Option<PathBuf>,
    /// Optional system package owner uid override (tests only; default 0).
    #[cfg(unix)]
    pub system_uid: Option<u32>,
}

impl DesktopRuntimeProbe {
    /// Host architecture normalized to Aiden's release artifact convention (`arm64` / `x64`).
    pub fn host_arch() -> String {
        match std::env::consts::ARCH {
            "aarch64" | "arm64" => "arm64".to_owned(),
            "x86_64" | "x64" => "x64".to_owned(),
            other => other.to_owned(),
        }
    }
}

/// Resolved desktop update runtime facts derived from [`DesktopRuntimeProbe`].
#[derive(Debug, Clone)]
pub struct DetectedDesktopUpdateRuntime {
    /// Resolved environment fed to [`crate::should_enable_app_updates`].
    pub environment: AppUpdaterEnvironment,
    /// Target architecture (`arm64` / `x64`).
    pub arch: String,
    /// Resolved `process.resourcesPath` equivalent (`Contents/Resources` or `<install>/resources`).
    pub resources_path: PathBuf,
    /// Running executable path.
    pub executable_path: PathBuf,
    /// Enclosing `.app` bundle on macOS when running inside `*.app/Contents/MacOS/<bin>`.
    pub app_bundle_path: Option<PathBuf>,
    /// Path to `app-update.yml` when present as a valid regular non-symlink file.
    pub app_update_config_path: Option<PathBuf>,
    /// Effective process uid on Unix (used for `app_update_needs_password`: root needs no password).
    pub uid: Option<u32>,
    /// Populated Linux AppImage runtime probe when on Linux.
    #[cfg(unix)]
    pub linux_appimage: Option<LinuxAppImageUpdateRuntime>,
    /// Populated Linux package runtime probe when on Linux.
    #[cfg(unix)]
    pub linux_package: Option<LinuxPackageUpdateRuntime>,
    /// Verified DEB/RPM installation details when eligible.
    #[cfg(unix)]
    pub linux_package_install: Option<LinuxPackageInstall>,
}

impl DetectedDesktopUpdateRuntime {
    /// Whether this process is running as root (`uid == Some(0)`).
    pub fn is_root(&self) -> bool {
        self.uid == Some(0)
    }
}

/// Check if `exe` sits at `<Bundle>.app/Contents/MacOS/<bin>` and return `<Bundle>.app`.
pub fn macos_app_bundle_for_executable(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    let contents_dir = macos_dir.parent()?;
    let bundle_dir = contents_dir.parent()?;
    if macos_dir.file_name().and_then(|n| n.to_str()) == Some("MacOS")
        && contents_dir.file_name().and_then(|n| n.to_str()) == Some("Contents")
        && bundle_dir.extension().and_then(|e| e.to_str()) == Some("app")
    {
        Some(bundle_dir.to_path_buf())
    } else {
        None
    }
}

/// Resolve `(app_bundle_path, resources_path)` for `platform` and `executable_path`.
///
/// - macOS `.app`: `(Some(<App>.app), <App>.app/Contents/Resources)`
/// - Linux: `(None, <install_dir>/resources)`
/// - Fallback: `(None, <exe_parent>)`
pub fn resolve_bundle_layout(platform: Platform, executable_path: &Path) -> (Option<PathBuf>, PathBuf) {
    match platform {
        Platform::MacOs => {
            if let Some(bundle) = macos_app_bundle_for_executable(executable_path) {
                let resources = bundle.join("Contents").join("Resources");
                return (Some(bundle), resources);
            }
            let fallback = executable_path.parent().map(Path::to_path_buf).unwrap_or_default();
            (None, fallback)
        }
        Platform::Linux => {
            let resources = executable_path.parent().map(|dir| dir.join("resources")).unwrap_or_default();
            (None, resources)
        }
        Platform::Other => (None, executable_path.parent().map(Path::to_path_buf).unwrap_or_default()),
    }
}

fn valid_update_config_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    meta.file_type().is_file()
        && !meta.file_type().is_symlink()
        && meta.len() > 0
        && meta.len() <= MAX_APP_UPDATE_CONFIG_BYTES
}

/// Detect packaged status, runtime profile, `app-update.yml`, and Linux AppImage/DEB/RPM
/// eligibility from `probe`.
pub fn detect_desktop_environment(probe: &DesktopRuntimeProbe) -> DetectedDesktopUpdateRuntime {
    let (app_bundle_path, resources_path) = resolve_bundle_layout(probe.platform, &probe.executable_path);
    let config_candidate = resources_path.join("app-update.yml");
    let update_config_exists = !resources_path.as_os_str().is_empty() && valid_update_config_file(&config_candidate);
    let app_update_config_path = update_config_exists.then_some(config_candidate);

    let linux_exe_inside_app_dir = probe.app_image.is_some()
        && probe
            .app_dir
            .as_deref()
            .is_some_and(|dir| !dir.as_os_str().is_empty() && probe.executable_path.starts_with(dir));
    let linux_package_marker_exists =
        !resources_path.as_os_str().is_empty() && resources_path.join("package-type").is_file();

    let is_packaged = match probe.platform {
        Platform::MacOs => !probe.debug_assertions && app_bundle_path.is_some(),
        Platform::Linux => {
            !probe.debug_assertions && (update_config_exists || linux_package_marker_exists || linux_exe_inside_app_dir)
        }
        Platform::Other => false,
    };

    let dev_override = probe.runtime_profile_env.as_deref().map(str::trim) == Some("development");
    let runtime_profile =
        if !is_packaged || dev_override { RuntimeProfile::Development } else { RuntimeProfile::Production };

    #[cfg(unix)]
    let (linux_appimage, linux_package, linux_appimage_eligible, linux_package_install) =
        if probe.platform == Platform::Linux {
            let appimage_rt = LinuxAppImageUpdateRuntime {
                app_image: probe.app_image.clone(),
                app_dir: probe.app_dir.clone(),
                resources_path: resources_path.clone(),
                executable_path: probe.executable_path.clone(),
                mount_info: probe.mount_info.clone(),
                uid: probe.uid,
            };
            let package_rt = LinuxPackageUpdateRuntime {
                resources_path: resources_path.clone(),
                executable_path: probe.executable_path.clone(),
                app_image: probe.app_image.clone(),
                uid: probe.uid,
                tools: probe.linux_tools.clone(),
                dpkg_info_dir: probe.dpkg_info_dir.clone(),
                system_uid: probe.system_uid,
            };
            let can_probe = is_packaged && runtime_profile == RuntimeProfile::Production && update_config_exists;
            let appimage_ok = can_probe && linux::can_update_linux_app_image(&appimage_rt);
            let pkg_install =
                if can_probe && !appimage_ok { linux_package::inspect_linux_package(&package_rt) } else { None };
            (Some(appimage_rt), Some(package_rt), appimage_ok, pkg_install)
        } else {
            (None, None, false, None)
        };

    #[cfg(unix)]
    let linux_package_eligible = linux_package_install.is_some();
    #[cfg(not(unix))]
    let linux_appimage_eligible = false;
    #[cfg(not(unix))]
    let linux_package_eligible = false;

    let environment = AppUpdaterEnvironment {
        is_packaged,
        platform: probe.platform,
        runtime_profile,
        update_config_exists,
        linux_appimage_eligible,
        linux_package_eligible,
    };

    DetectedDesktopUpdateRuntime {
        environment,
        arch: probe.arch.clone(),
        resources_path,
        executable_path: probe.executable_path.clone(),
        app_bundle_path,
        app_update_config_path,
        uid: probe.uid,
        #[cfg(unix)]
        linux_appimage,
        #[cfg(unix)]
        linux_package,
        #[cfg(unix)]
        linux_package_install,
    }
}
