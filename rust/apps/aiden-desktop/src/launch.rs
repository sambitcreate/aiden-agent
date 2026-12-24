//! Launch: the environment is read once into an [`EnvSnapshot`], the profile resolved and
//! bootstrapped, and the single-writer lease taken before any profile file is opened.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_core::{EnvSnapshot, Platform, RandomIds, SystemClock};
pub use aiden_profile::ProfileLease;
use aiden_profile::RuntimeProfileInput;

use crate::app::{AppPaths, LaunchEnv};

/// The variables the launch reads (and nothing else).
pub const ENV_NAMES: [&str; 21] = [
    "HOME",
    "XDG_CONFIG_HOME",
    "AIDEN_CONFIG_DIR",
    "AIDEN_RUNTIME_PROFILE",
    "AIDEN_DISABLE_PRODUCTION_DIAGNOSTICS",
    "AIDEN_DISABLE_RENDERER_DIAGNOSTICS",
    aiden_shell_core::app_navigation::AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV,
    aiden_ui::platform::EXPERIMENTAL_TEXT_RENDERER_ENV,
    aiden_ui::platform::DEV_TEXT_RENDERER_UI_ENV,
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
    // Alerts on paired phones.
    aiden_remote_server::push::client::PUSH_SWITCH_ENV,
    aiden_remote_server::push::client::PUSH_RELAY_TOKEN_ENV,
];

/// The desktop's own arguments (Rune's tooling flags are parsed by Rune).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopArgs {
    /// `--version`.
    pub version: bool,
    /// `--list-scenes`: print registered `--scene` names (one per line) and exit.
    pub list_scenes: bool,
    /// `--unwind-check`: verify deep stack unwinding and destructor execution, then exit.
    pub unwind_check: bool,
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
        if arg == "--list-scenes" {
            out.list_scenes = true;
        } else if arg == "--unwind-check" {
            out.unwind_check = true;
        } else if arg == "--profile-dir" {
            out.profile_dir = it.next().map(PathBuf::from);
        } else if let Some(dir) = arg.strip_prefix("--profile-dir=") {
            out.profile_dir = Some(PathBuf::from(dir));
        }
    }
    out
}

/// Names of every registered `--scene`, in registration order (`scenes::SCENES`).
pub fn scene_names() -> impl Iterator<Item = &'static str> {
    crate::scenes::SCENES.iter().map(|(name, _)| *name)
}

/// Stack depth of the `--unwind-check` self-test (frames pushed before unwinding).
pub const UNWIND_CHECK_FRAMES: usize = 17;
/// RAII drop guards held per frame during `--unwind-check`.
const UNWIND_GUARDS_PER_FRAME: usize = 2;
/// Expected total destructor runs across all [`UNWIND_CHECK_FRAMES`] frames.
pub const UNWIND_CHECK_EXPECTED_DROPS: usize = UNWIND_CHECK_FRAMES * UNWIND_GUARDS_PER_FRAME;
const UNWIND_CHECK_MARKER: &str = "aiden-unwind-check";

/// Outcome of [`run_unwind_check`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnwindCheckReport {
    /// Non-inlined stack frames unwound.
    pub frames: usize,
    /// RAII destructors executed during the unwind.
    pub dropped: usize,
}

struct UnwindDropCounter<'a> {
    drops: &'a AtomicUsize,
}

impl Drop for UnwindDropCounter<'_> {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

struct UnwindArcGuard<'a> {
    drops: &'a AtomicUsize,
    _anchor: Arc<()>,
}

impl Drop for UnwindArcGuard<'_> {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

#[inline(never)]
fn unwind_check_frame(remaining: usize, drops: &AtomicUsize, anchor: &Arc<()>) -> usize {
    let remaining = std::hint::black_box(remaining);
    let counter = UnwindDropCounter { drops };
    let arc_guard = UnwindArcGuard { drops, _anchor: Arc::clone(anchor) };
    std::hint::black_box((&counter, &arc_guard));
    if remaining <= 1 {
        // Enter the unwinder directly so every frame's landing pads and destructors run without
        // mutating or printing through the global panic hook.
        std::panic::resume_unwind(Box::new(UNWIND_CHECK_MARKER));
    }
    std::hint::black_box(unwind_check_frame(remaining - 1, drops, anchor).wrapping_add(1))
}

/// Self-check verifying that panic unwinding walks [`UNWIND_CHECK_FRAMES`] non-inlined stack
/// frames, preserves the unwind payload, and runs every frame's `Drop` handlers cleanly.
pub fn run_unwind_check() -> Result<UnwindCheckReport, String> {
    let drops = AtomicUsize::new(0);
    let anchor = Arc::new(());
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        std::hint::black_box(unwind_check_frame(UNWIND_CHECK_FRAMES, &drops, &anchor));
    }));
    let payload_ok = match outcome {
        Ok(()) => false,
        Err(payload) => payload.downcast_ref::<&'static str>().copied() == Some(UNWIND_CHECK_MARKER),
    };
    let dropped = drops.load(Ordering::SeqCst);
    let alone = Arc::strong_count(&anchor) == 1;
    if payload_ok && alone && dropped == UNWIND_CHECK_EXPECTED_DROPS {
        Ok(UnwindCheckReport { frames: UNWIND_CHECK_FRAMES, dropped })
    } else {
        Err(format!(
            "payload_ok={payload_ok}, dropped={dropped}/{UNWIND_CHECK_EXPECTED_DROPS}, anchor_refs={}",
            Arc::strong_count(&anchor)
        ))
    }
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

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use super::{
        DesktopArgs, UNWIND_CHECK_EXPECTED_DROPS, UNWIND_CHECK_FRAMES, UnwindCheckReport, parse_args, run_unwind_check,
        scene_names,
    };

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parse_args_handles_self_check_flags_and_preserves_rune_tooling_flags() {
        assert_eq!(
            parse_args(&argv(&["aiden-desktop", "--list-scenes"])),
            DesktopArgs { list_scenes: true, ..DesktopArgs::default() }
        );
        assert_eq!(
            parse_args(&argv(&["aiden-desktop", "--unwind-check"])),
            DesktopArgs { unwind_check: true, ..DesktopArgs::default() }
        );
        assert_eq!(
            parse_args(&argv(&[
                "aiden-desktop",
                "--profile-dir",
                "/tmp/p1",
                "--scene",
                "inline-visuals",
                "--snap",
                "/tmp/out.png",
                "--settle",
            ])),
            DesktopArgs { profile_dir: Some(PathBuf::from("/tmp/p1")), ..DesktopArgs::default() }
        );
        assert_eq!(
            parse_args(&argv(&["aiden-desktop", "--profile-dir=/tmp/p2", "--version", "--list-scenes"])),
            DesktopArgs {
                version: true,
                list_scenes: true,
                unwind_check: false,
                profile_dir: Some(PathBuf::from("/tmp/p2")),
            }
        );
    }

    #[test]
    fn scene_names_matches_registered_scenes_without_duplicates() {
        let names: Vec<&str> = scene_names().collect();
        let expected: Vec<&str> = crate::scenes::SCENES.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, expected);
        assert!(names.contains(&"inline-visuals"));
        let unique: HashSet<&str> = names.iter().copied().collect();
        assert_eq!(unique.len(), names.len());
    }

    #[test]
    fn unwind_check_unwinds_all_frames_and_drops_every_guard() {
        let report = run_unwind_check();
        assert_eq!(report, Ok(UnwindCheckReport { frames: UNWIND_CHECK_FRAMES, dropped: UNWIND_CHECK_EXPECTED_DROPS }));
    }

    #[test]
    fn env_names_captures_experimental_text_renderer_flags_through_launch_env() {
        use aiden_core::{EnvSnapshot, Platform};
        use aiden_ui::platform::{
            DEV_TEXT_RENDERER_UI_ENV, EXPERIMENTAL_TEXT_RENDERER_ENV, TextRendererPref,
            experimental_text_renderer_ui_enabled,
        };

        assert!(
            super::ENV_NAMES.contains(&EXPERIMENTAL_TEXT_RENDERER_ENV),
            "launch ENV_NAMES must include {EXPERIMENTAL_TEXT_RENDERER_ENV}"
        );
        assert!(
            super::ENV_NAMES.contains(&DEV_TEXT_RENDERER_UI_ENV),
            "launch ENV_NAMES must include {DEV_TEXT_RENDERER_UI_ENV}"
        );
        assert!(
            super::ENV_NAMES.contains(&aiden_shell_core::app_navigation::AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV),
            "launch ENV_NAMES must include AIDEN_DEV_DEEP_LINK_PROTOCOL"
        );

        let filter_snapshot = |pairs: &[(&str, &str)]| {
            EnvSnapshot::from_pairs(pairs.iter().copied().filter(|(k, _)| super::ENV_NAMES.contains(k)))
        };

        let default_env = super::launch_env(&filter_snapshot(&[]), Platform::MacOs, (1280.0, 800.0));
        assert_eq!(
            TextRendererPref::from_env_value(default_env.env_snapshot.get(EXPERIMENTAL_TEXT_RENDERER_ENV)),
            TextRendererPref::Default
        );
        assert!(!experimental_text_renderer_ui_enabled(
            default_env.env_snapshot.get(EXPERIMENTAL_TEXT_RENDERER_ENV),
            default_env.env_snapshot.get(DEV_TEXT_RENDERER_UI_ENV),
        ));

        let windfoil_env = super::launch_env(
            &filter_snapshot(&[(EXPERIMENTAL_TEXT_RENDERER_ENV, "windfoil")]),
            Platform::MacOs,
            (1280.0, 800.0),
        );
        assert_eq!(
            TextRendererPref::from_env_value(windfoil_env.env_snapshot.get(EXPERIMENTAL_TEXT_RENDERER_ENV)),
            TextRendererPref::Windfoil
        );
        assert!(experimental_text_renderer_ui_enabled(
            windfoil_env.env_snapshot.get(EXPERIMENTAL_TEXT_RENDERER_ENV),
            windfoil_env.env_snapshot.get(DEV_TEXT_RENDERER_UI_ENV),
        ));

        let dev_ui_env =
            super::launch_env(&filter_snapshot(&[(DEV_TEXT_RENDERER_UI_ENV, "1")]), Platform::MacOs, (1280.0, 800.0));
        assert_eq!(
            TextRendererPref::from_env_value(dev_ui_env.env_snapshot.get(EXPERIMENTAL_TEXT_RENDERER_ENV)),
            TextRendererPref::Default
        );
        assert!(experimental_text_renderer_ui_enabled(
            dev_ui_env.env_snapshot.get(EXPERIMENTAL_TEXT_RENDERER_ENV),
            dev_ui_env.env_snapshot.get(DEV_TEXT_RENDERER_UI_ENV),
        ));
    }
}
