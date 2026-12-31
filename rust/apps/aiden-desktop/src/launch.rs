//! Launch: the environment is read once into an [`EnvSnapshot`], the profile resolved and
//! bootstrapped, and the single-writer lease taken before any profile file is opened.

pub(crate) mod electron_data;
pub mod env_names;
pub mod run;
pub mod trial;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_core::{EnvSnapshot, Platform, RandomIds, SystemClock};
pub use aiden_profile::ProfileLease;
use aiden_profile::RuntimeProfileInput;

use crate::app::{AppPaths, LaunchEnv};

/// The variables the app reads by itself. What its other modules look up is in
/// [`env_names::MODULE_ENV_NAMES`]; [`env_names::all`] is both, and nothing else reaches the app.
pub const ENV_NAMES: [&str; 46] = [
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
    // Pi's loopback callback bind host for provider sign-ins.
    "PI_OAUTH_CALLBACK_HOST",
    // Pi's host for Kimi Code sign-in.
    "KIMI_CODE_OAUTH_HOST",
    "KIMI_OAUTH_HOST",
    // Linux AppImage runtime mount/path facts (`app-updater-linux.ts`).
    "APPIMAGE",
    "APPDIR",
    // Alerts on paired phones.
    aiden_remote_server::push::client::PUSH_SWITCH_ENV,
    aiden_remote_server::push::client::PUSH_RELAY_TOKEN_ENV,
    // The Linux session: the window frame (`window-chrome.ts`), the keyring
    // (`linux-password-store.ts`), Quick Chat's stage, and the desktop bus.
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "XDG_SESSION_TYPE",
    "DESKTOP_SESSION",
    "GNOME_DESKTOP_SESSION_ID",
    "KDE_FULL_SESSION",
    "KDE_SESSION_VERSION",
    "HYPRLAND_INSTANCE_SIGNATURE",
    "SWAYSOCK",
    "I3SOCK",
    "NIRI_SOCKET",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    // Where installed desktop entries live (`linux-dictation-portal.ts`).
    "XDG_DATA_HOME",
    "XDG_DATA_DIRS",
    "DISPLAY",
    // Automated starts, where nobody sits at the window: no banner, and no interrupted workflow
    // goes on by itself (`isInteractiveAttendedDesktopLaunch`).
    "NODE_ENV",
    "CI",
    "AIDEN_E2E",
    "AIDEN_SMOKE",
    "AIDEN_PACKAGED_SOAK",
    HEADLESS_ENV,
];

/// Set for every `--profile-dir` launch: a test or a render on a scratch profile.
pub const HEADLESS_ENV: &str = "AIDEN_HEADLESS";

/// The snapshot entry [`with_linux_password_store`] adds: never read from the environment.
pub const PASSWORD_STORE_VALUE: &str = "--password-store";

/// `applyLinuxPasswordStore`: resolves the keyring once, before anything encrypts, so every store
/// opened in this launch uses the same one.
#[must_use]
pub fn with_linux_password_store(env: EnvSnapshot, platform: Platform, argv: &[String]) -> EnvSnapshot {
    match aiden_secrets::resolve_linux_password_store(platform, &env, argv) {
        Some(store) => env.with(PASSWORD_STORE_VALUE, store),
        None => env,
    }
}

/// A launch on a scratch profile (`--profile-dir`) is a test or a render, never a person's own.
#[must_use]
pub fn attended_or_headless(env: EnvSnapshot, args: &DesktopArgs) -> EnvSnapshot {
    if args.profile_dir.is_some() { env.with(HEADLESS_ENV, "1") } else { env }
}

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

/// Resolves the real profile from the environment.
pub fn resolve_paths(env: &EnvSnapshot, platform: Platform) -> Result<AppPaths, String> {
    resolve_paths_of(env, platform, std::env::current_exe().ok().as_deref(), cfg!(debug_assertions))
}

fn resolve_paths_of(
    env: &EnvSnapshot,
    platform: Platform,
    executable: Option<&Path>,
    debug_assertions: bool,
) -> Result<AppPaths, String> {
    let home = aiden_profile::home_dir(env).ok_or("HOME is not set.")?;
    let app_data = aiden_profile::electron_app_data(platform, env, &home);
    let own_user_data = trial::user_data(&app_data, executable).map(|dir| dir.to_string_lossy().into_owned());
    let profile = aiden_profile::resolve_runtime_profile(&RuntimeProfileInput {
        app_data_path: &app_data,
        explicit_user_data_path: own_user_data.as_deref(),
        home_path: &home,
        // Electron's `app.isPackaged`, the value `configureRuntimeProfile` hands
        // `resolveRuntimeProfile`, from the same `aiden-profile` check the Dock badge narrows
        // (`isPackagedRuntime`): a release build, and on macOS one inside a `.app` bundle. A release
        // binary run outside a macOS `.app` therefore gets the development profile (and no badge),
        // never the production profile.
        is_packaged: aiden_profile::is_packaged_build_for(platform, executable, debug_assertions),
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
        opener: Arc::new(crate::links::SystemOpener::default()),
        redirect: None,
        transcript_image_allow_address: None,
    }
}

impl LaunchEnv {
    /// `child_env`, for what takes a snapshot.
    pub fn program_env(&self) -> EnvSnapshot {
        EnvSnapshot::from_pairs(self.child_env.iter().cloned())
    }

    /// What hooks pick their names from (`process.env`), with the switch that turns them all off.
    /// They search the `PATH` Aiden was started with, not the longer one of a command.
    pub(crate) fn hook_env(&self) -> std::collections::BTreeMap<String, String> {
        let mut env: std::collections::BTreeMap<_, _> = self.child_env.iter().cloned().collect();
        for name in ["PATH", "AIDEN_HOOKS"] {
            match self.env_snapshot.get(name) {
                Some(value) => drop(env.insert(name.to_owned(), value.to_owned())),
                None => drop(env.remove(name)),
            }
        }
        env
    }

    /// Takes `child_env` from the person's whole environment.
    #[must_use]
    pub fn with_whole_environment(mut self, whole: &EnvSnapshot) -> Self {
        self.child_env = aiden_tools::bounded_shell::agent_run_command_env(whole);
        self
    }
}

/// [`launch_env`] of this process: the programs it starts get the person's whole environment, while
/// the app itself still reads only [`env_names::all`].
pub fn process_launch_env(env: &EnvSnapshot, platform: Platform, viewport: (f32, f32)) -> LaunchEnv {
    launch_env(env, platform, viewport).with_whole_environment(&EnvSnapshot::capture_all())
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

    /// A name left out of `ENV_NAMES` never reaches the app, and its Linux branch silently stays off.
    #[test]
    fn the_launch_snapshot_carries_the_linux_session() {
        use aiden_core::{EnvSnapshot, Platform};
        use aiden_shared::window_chrome::is_tiling_window_manager;

        let launched = |pairs: &[(&str, &str)]| {
            EnvSnapshot::from_pairs(pairs.iter().copied().filter(|(name, _)| super::ENV_NAMES.contains(name)))
        };
        for session in [
            ("HYPRLAND_INSTANCE_SIGNATURE", "sig"),
            ("SWAYSOCK", "/run/user/1000/sway.sock"),
            ("NIRI_SOCKET", "/run/user/1000/niri.sock"),
            ("I3SOCK", "/run/user/1000/i3.sock"),
            ("XDG_CURRENT_DESKTOP", "Hyprland"),
            ("XDG_SESSION_DESKTOP", "sway"),
            ("DESKTOP_SESSION", "river"),
        ] {
            assert!(is_tiling_window_manager(&launched(&[session])), "{} is lost at launch", session.0);
        }
        let bus = "unix:path=/run/user/1000/bus,guid=0123456789abcdef0123456789abcdef";
        let listed = format!("tcp:host=example;{bus}");
        let address = aiden_secrets::linux_session_bus_address(&launched(&[("DBUS_SESSION_BUS_ADDRESS", &listed)]));
        assert_eq!(address.as_deref(), Some(bus));
        // A desktop Chromium knows needs no choice; the person's own choice always reaches the keyring.
        let argv = ["aiden-agent".to_owned(), "--password-store=gnome-libsecret".to_owned()];
        let hyprland = launched(&[("XDG_CURRENT_DESKTOP", "Hyprland")]);
        let env = super::with_linux_password_store(hyprland.clone(), Platform::Linux, &argv);
        assert_eq!(env.get(super::PASSWORD_STORE_VALUE), Some("gnome-libsecret"));
        let mac = super::with_linux_password_store(hyprland, Platform::MacOs, &argv);
        assert_eq!(mac.get(super::PASSWORD_STORE_VALUE), None);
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
