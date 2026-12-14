//! Profile directory management for the Aiden Browser Engine sidecar.
//!
//! Uses `AIDEN_BROWSER_PROFILE` when passed by the host (or a throwaway profile when
//! `--ephemeral` / `--html-snapshot` is requested or another engine holds the lock).

use std::fs::File;
use std::path::{Path, PathBuf};

pub struct Profile {
    /// CEF `root_cache_path`.
    pub root: PathBuf,
    /// CEF `cache_path` inside `root`.
    pub cache: PathBuf,
    /// Deleted on exit when true.
    pub temporary: bool,
    _lock: Option<File>,
}

impl Profile {
    pub fn open(ephemeral: bool) -> Self {
        let profile = Self::open_dir(ephemeral);
        #[cfg(target_os = "macos")]
        let _ = crate::mac_app::decide_cookie_key(profile.temporary);
        profile
    }

    fn open_dir(ephemeral: bool) -> Self {
        if !ephemeral {
            let lasting_root = std::env::var_os("AIDEN_BROWSER_PROFILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| state_dir().join("browser-profile"));
            if let Some(lock) = acquire_lock(&lasting_root) {
                let root = std::fs::canonicalize(&lasting_root).unwrap_or(lasting_root);
                return Self { cache: root.join("Default"), root, temporary: false, _lock: Some(lock) };
            }
        }

        let base = std::env::var_os("AIDEN_BROWSER_PROFILE")
            .map(PathBuf::from)
            .map(|p| scratch_dir(&p))
            .unwrap_or_else(|| std::env::temp_dir().join("aiden-browser-engine-throwaway"));
        remove_dead_scratch(&base);
        let raw_root = base.join(format!("pid-{}", std::process::id()));
        std::fs::create_dir_all(&raw_root).ok();
        let root = std::fs::canonicalize(&raw_root).unwrap_or(raw_root);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).ok();
        }
        let lock = acquire_lock(&root);
        Self { cache: root.join("Default"), root, temporary: true, _lock: lock }
    }
}

fn scratch_dir(root: &Path) -> PathBuf {
    let name = root.file_name().map_or_else(|| "browser-profile".into(), |n| n.to_string_lossy().into_owned());
    root.with_file_name(format!("{name}-throwaway"))
}

#[cfg(target_os = "macos")]
fn state_dir() -> PathBuf {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()));
    home.join("Library/Application Support/com.aiden.agent")
}

#[cfg(target_os = "linux")]
fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())).join(".local/state"))
        .join("com.aiden.agent")
}

#[cfg(windows)]
fn state_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("com.aiden.agent")
}

fn acquire_lock(root: &Path) -> Option<File> {
    std::fs::create_dir_all(root).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).ok();
    }
    let file = File::options().create(true).truncate(false).write(true).open(root.join("engine.lock")).ok()?;
    file.try_lock().is_ok().then_some(file)
}

fn remove_dead_scratch(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.strip_prefix("pid-")).and_then(|p| p.parse::<i32>().ok()) else {
            continue;
        };
        if is_pid_dead(pid) {
            std::fs::remove_dir_all(e.path()).ok();
        }
    }
}

#[cfg(unix)]
fn is_pid_dead(pid: i32) -> bool {
    // SAFETY: `kill(pid, 0)` only checks process existence without delivering a signal.
    (unsafe { libc::kill(pid, 0) }) != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn is_pid_dead(_pid: i32) -> bool {
    false
}
