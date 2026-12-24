//! Port of `main/linux-display-backend-core.ts` and `main/linux-password-store.ts` (`#1077`).
//!
//! Resolves the Linux Ozone display backend (`wayland` vs `x11`) and selects a keyring-backed
//! `--password-store` on Linux sessions Chromium's `os_crypt` does not recognize (such as Hyprland
//! and other tiling Wayland compositors), avoiding unencrypted `basic_text` fallback.

use std::collections::{BTreeMap, BTreeSet};
use std::process::{Command, Stdio};

use aiden_core::{EnvSnapshot, Platform};

use crate::safe_storage::LinuxBackend;

/// `LinuxDisplayBackend`: resolved Linux display server backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinuxDisplayBackend {
    Wayland,
    X11,
}

impl LinuxDisplayBackend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
        }
    }
}

/// `LinuxPasswordStoreBackend`: keyring backend selected for Chromium `--password-store`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinuxPasswordStoreBackend {
    GnomeLibsecret,
    Kwallet6,
    Kwallet5,
}

impl LinuxPasswordStoreBackend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GnomeLibsecret => "gnome-libsecret",
            Self::Kwallet6 => "kwallet6",
            Self::Kwallet5 => "kwallet5",
        }
    }

    /// Map to [`LinuxBackend`].
    pub const fn to_linux_backend(self) -> LinuxBackend {
        match self {
            Self::GnomeLibsecret => LinuxBackend::GnomeLibsecret,
            Self::Kwallet6 => LinuxBackend::Kwallet6,
            Self::Kwallet5 => LinuxBackend::Kwallet5,
        }
    }
}

/// `LinuxCommandLineLike`: minimal command-line switch interface.
pub trait LinuxCommandLineLike {
    fn has_switch(&self, name: &str) -> bool;
    fn get_switch_value(&self, name: &str) -> String;
}

/// `LinuxPasswordStoreCommandLine`: switch reader + writer.
pub trait LinuxPasswordStoreCommandLine: LinuxCommandLineLike {
    fn append_switch(&mut self, name: &str, value: Option<&str>);
}

/// `DbusProbeCommandResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbusProbeCommandResult {
    pub status: Option<i32>,
    pub stdout: String,
    pub error_code: Option<String>,
}

/// `readCliSwitchValue`: reads the last occurrence of `--<switch>=<value>` or `--<switch> <value>`
/// before any `--` terminator.
pub fn read_cli_switch_value<S: AsRef<str>>(argv: &[S], switch_name: &str) -> Option<String> {
    let exact_flag = format!("--{switch_name}");
    let prefix = format!("{exact_flag}=");
    let mut found: Option<String> = None;
    let mut index = 0usize;
    while index < argv.len() {
        let arg = argv[index].as_ref();
        if arg == "--" {
            break;
        }
        if let Some(rest) = arg.strip_prefix(&prefix) {
            found = Some(rest.to_owned());
        } else if arg == exact_flag {
            match argv.get(index + 1).map(AsRef::as_ref) {
                Some(next) if next != "--" && !next.starts_with('-') => {
                    found = Some(next.to_owned());
                    index += 1;
                }
                _ => found = Some(String::new()),
            }
        }
        index += 1;
    }
    found
}

/// `hasCliSwitch`.
pub fn has_cli_switch<S: AsRef<str>>(argv: &[S], switch_name: &str) -> bool {
    read_cli_switch_value(argv, switch_name).is_some()
}

/// `isWaylandSession`.
pub fn is_wayland_session(env: &EnvSnapshot) -> bool {
    if env.get("XDG_SESSION_TYPE").is_some_and(|v| v.trim().eq_ignore_ascii_case("wayland")) {
        return true;
    }
    env.get("WAYLAND_DISPLAY").is_some_and(|v| !v.trim().is_empty())
}

fn resolve_ozone_platform_value(raw: Option<&str>) -> Option<LinuxDisplayBackend> {
    let normalized = raw?.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    if normalized == "wayland" { Some(LinuxDisplayBackend::Wayland) } else { Some(LinuxDisplayBackend::X11) }
}

/// `resolveLinuxDisplayBackend`.
pub fn resolve_linux_display_backend<S: AsRef<str>>(
    env: &EnvSnapshot,
    argv: Option<&[S]>,
    command_line: Option<&dyn LinuxCommandLineLike>,
    explicit_ozone_platform: Option<&str>,
) -> LinuxDisplayBackend {
    let cli_platform = if let Some(explicit) = explicit_ozone_platform {
        Some(explicit.to_owned())
    } else if let Some(cl) = command_line
        && cl.has_switch("ozone-platform")
    {
        Some(cl.get_switch_value("ozone-platform"))
    } else if let Some(args) = argv {
        read_cli_switch_value(args, "ozone-platform")
    } else {
        None
    };
    resolve_ozone_platform_value(cli_platform.as_deref()).unwrap_or_else(|| {
        if is_wayland_session(env) { LinuxDisplayBackend::Wayland } else { LinuxDisplayBackend::X11 }
    })
}

const CHROMIUM_RECOGNIZED_XDG_DESKTOPS: [&str; 10] =
    ["cinnamon", "x-cinnamon", "deepin", "gnome", "kde", "lxqt", "pantheon", "ukui", "unity", "xfce"];

const CHROMIUM_RECOGNIZED_DESKTOP_SESSIONS: [&str; 15] = [
    "cinnamon",
    "deepin",
    "gnome",
    "kde",
    "kde4",
    "kde-plasma",
    "kde-plasma-safe",
    "lxqt",
    "mate",
    "pantheon",
    "plasma",
    "ukui",
    "unity",
    "xfce",
    "xubuntu",
];

/// `isChromiumRecognizedLinuxDesktop`.
pub fn is_chromium_recognized_linux_desktop(env: &EnvSnapshot) -> bool {
    let current_desktop = env.get("XDG_CURRENT_DESKTOP").unwrap_or("").trim().to_ascii_lowercase();
    if current_desktop.split(':').any(|token| CHROMIUM_RECOGNIZED_XDG_DESKTOPS.contains(&token.trim())) {
        return true;
    }
    let session = env.get("DESKTOP_SESSION").unwrap_or("").trim().to_ascii_lowercase();
    if !session.is_empty()
        && (CHROMIUM_RECOGNIZED_DESKTOP_SESSIONS.contains(&session.as_str())
            || session.contains("xfce")
            || session.starts_with("kde"))
    {
        return true;
    }
    if env.get("KDE_FULL_SESSION").is_some_and(|v| !v.trim().is_empty()) {
        return true;
    }
    if env.get("GNOME_DESKTOP_SESSION_ID").is_some_and(|v| !v.trim().is_empty()) {
        return true;
    }
    false
}

fn normalize_posix(value: &str) -> String {
    let trailing_slash = value.len() > 1 && value.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for segment in value.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let mut normalized = format!("/{}", parts.join("/"));
    if trailing_slash && normalized != "/" {
        normalized.push('/');
    }
    normalized
}

fn is_safe_runtime_dir(value: Option<&str>) -> Option<&str> {
    let value = value?;
    if value.is_empty() || value.len() > 4096 || !value.starts_with('/') {
        return None;
    }
    if !value.chars().all(|c| (c as u32) >= 32 && (c as u32) != 127) {
        return None;
    }
    let normalized = normalize_posix(value);
    if normalized == value || format!("{normalized}/") == value { Some(value) } else { None }
}

fn is_valid_local_dbus_address(entry: &str) -> bool {
    let rest = if let Some(after) = entry.strip_prefix("unix:path=/") {
        after
    } else if let Some(after) = entry.strip_prefix("unix:abstract=") {
        after
    } else {
        return false;
    };
    let (body, guid) = match rest.split_once(",guid=") {
        Some((b, g)) => (b, Some(g)),
        None => (rest, None),
    };
    if let Some(g) = guid
        && (g.len() != 32 || !g.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return false;
    }
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            if i + 2 >= bytes.len() || !bytes[i + 1].is_ascii_hexdigit() || !bytes[i + 2].is_ascii_hexdigit() {
                return false;
            }
            i += 3;
        } else if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-') {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

fn encode_dbus_address_path(socket_path: &str) -> String {
    let mut encoded = String::with_capacity(socket_path.len());
    for byte in socket_path.as_bytes() {
        let b = *byte;
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'/' | b'_');
        if unreserved {
            encoded.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    encoded
}

fn default_is_unix_socket(candidate_path: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::metadata(candidate_path).is_ok_and(|meta| meta.file_type().is_socket())
    }
    #[cfg(not(unix))]
    {
        let _ = candidate_path;
        false
    }
}

/// `resolveLinuxSessionBusAddress`.
pub fn resolve_linux_session_bus_address<F>(env: &EnvSnapshot, mut is_unix_socket: F) -> Option<String>
where
    F: FnMut(&str) -> bool,
{
    if let Some(explicit) = env.get("DBUS_SESSION_BUS_ADDRESS").map(str::trim).filter(|v| !v.is_empty()) {
        if explicit.len() > 4096 {
            return None;
        }
        return explicit.split(';').map(str::trim).find(|entry| is_valid_local_dbus_address(entry)).map(str::to_owned);
    }
    let runtime_dir = is_safe_runtime_dir(env.get("XDG_RUNTIME_DIR"))?;
    let normalized = normalize_posix(runtime_dir);
    let trimmed = normalized.trim_end_matches('/');
    let socket_path = if trimmed.is_empty() { "/bus".to_owned() } else { format!("{trimmed}/bus") };
    if !is_unix_socket(&socket_path) {
        return None;
    }
    Some(format!("unix:path={}", encode_dbus_address_path(&socket_path)))
}

/// `selectBackendFromDbusNamesOutput`.
pub fn select_backend_from_dbus_names_output(output: &str) -> Option<LinuxPasswordStoreBackend> {
    let mut tokens: BTreeSet<&str> = BTreeSet::new();
    let is_delim = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '[' | ']' | '(' | ')' | ',');
    for candidate in ["org.freedesktop.secrets", "org.kde.kwalletd6", "org.kde.kwalletd5"] {
        let mut search_from = 0usize;
        while let Some(offset) = output[search_from..].find(candidate) {
            let start = search_from + offset;
            let end = start + candidate.len();
            let left_ok = start == 0 || output[..start].chars().next_back().is_some_and(is_delim);
            let right_ok = end == output.len() || output[end..].chars().next().is_some_and(is_delim);
            if left_ok && right_ok {
                tokens.insert(candidate);
                break;
            }
            search_from = start + 1;
        }
    }
    if tokens.contains("org.freedesktop.secrets") {
        return Some(LinuxPasswordStoreBackend::GnomeLibsecret);
    }
    if tokens.contains("org.kde.kwalletd6") {
        return Some(LinuxPasswordStoreBackend::Kwallet6);
    }
    if tokens.contains("org.kde.kwalletd5") {
        return Some(LinuxPasswordStoreBackend::Kwallet5);
    }
    None
}

fn dbus_probe_args(command: &str, method: &str) -> Vec<String> {
    match command {
        "dbus-send" => vec![
            "--session".to_owned(),
            "--dest=org.freedesktop.DBus".to_owned(),
            "--type=method_call".to_owned(),
            "--print-reply".to_owned(),
            "/org/freedesktop/DBus".to_owned(),
            format!("org.freedesktop.DBus.{method}"),
        ],
        "gdbus" => vec![
            "call".to_owned(),
            "--session".to_owned(),
            "--dest".to_owned(),
            "org.freedesktop.DBus".to_owned(),
            "--object-path".to_owned(),
            "/org/freedesktop/DBus".to_owned(),
            "--method".to_owned(),
            format!("org.freedesktop.DBus.{method}"),
        ],
        _ => vec![
            "--user".to_owned(),
            "call".to_owned(),
            "org.freedesktop.DBus".to_owned(),
            "/org/freedesktop/DBus".to_owned(),
            "org.freedesktop.DBus".to_owned(),
            method.to_owned(),
        ],
    }
}

fn default_run_probe(command: &str, args: &[String], env: &BTreeMap<String, String>) -> DbusProbeCommandResult {
    let mut cmd = Command::new(command);
    cmd.args(args).env_clear().envs(env).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    match cmd.output() {
        Ok(output) => DbusProbeCommandResult {
            status: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            error_code: None,
        },
        Err(err) => DbusProbeCommandResult {
            status: None,
            stdout: String::new(),
            error_code: if err.kind() == std::io::ErrorKind::NotFound { Some("ENOENT".to_owned()) } else { None },
        },
    }
}

/// `probeLinuxSecretServiceBackend`.
pub fn probe_linux_secret_service_backend<F>(
    bus_address: &str,
    source_env: &EnvSnapshot,
    mut run_probe: F,
) -> Option<LinuxPasswordStoreBackend>
where
    F: FnMut(&str, &[String], &BTreeMap<String, String>) -> DbusProbeCommandResult,
{
    let mut probe_env = BTreeMap::new();
    let path_val = source_env.non_empty("PATH").unwrap_or("/usr/bin:/bin");
    probe_env.insert("PATH".to_owned(), path_val.to_owned());
    probe_env.insert("LANG".to_owned(), "C.UTF-8".to_owned());
    probe_env.insert("LC_ALL".to_owned(), "C.UTF-8".to_owned());
    probe_env.insert("DBUS_SESSION_BUS_ADDRESS".to_owned(), bus_address.to_owned());
    if let Some(runtime_dir) = is_safe_runtime_dir(source_env.get("XDG_RUNTIME_DIR")) {
        probe_env.insert("XDG_RUNTIME_DIR".to_owned(), normalize_posix(runtime_dir));
    }
    for tool in ["dbus-send", "gdbus", "busctl"] {
        let active_args = dbus_probe_args(tool, "ListNames");
        let active = run_probe(tool, &active_args, &probe_env);
        if active.error_code.as_deref() == Some("ENOENT") {
            continue;
        }
        if active.status != Some(0) {
            return None;
        }
        if let Some(backend) = select_backend_from_dbus_names_output(&active.stdout) {
            return Some(backend);
        }
        let activatable_args = dbus_probe_args(tool, "ListActivatableNames");
        let activatable = run_probe(tool, &activatable_args, &probe_env);
        if activatable.status != Some(0) {
            return None;
        }
        return select_backend_from_dbus_names_output(&activatable.stdout);
    }
    None
}

/// `resolveLinuxPasswordStore` with injected socket check and D-Bus probe runner.
pub fn resolve_linux_password_store_with<S, FSocket, FProbe>(
    platform: Platform,
    command_line: &dyn LinuxCommandLineLike,
    env: &EnvSnapshot,
    argv: &[S],
    is_unix_socket: FSocket,
    run_probe: FProbe,
) -> Option<LinuxPasswordStoreBackend>
where
    S: AsRef<str>,
    FSocket: FnMut(&str) -> bool,
    FProbe: FnMut(&str, &[String], &BTreeMap<String, String>) -> DbusProbeCommandResult,
{
    if platform != Platform::Linux {
        return None;
    }
    if command_line.has_switch("password-store") || has_cli_switch(argv, "password-store") {
        return None;
    }
    if is_chromium_recognized_linux_desktop(env) {
        return None;
    }
    let bus_address = resolve_linux_session_bus_address(env, is_unix_socket)?;
    probe_linux_secret_service_backend(&bus_address, env, run_probe)
}

/// `applyLinuxPasswordStore`: resolves and appends `--password-store=<backend>` when needed.
pub fn apply_linux_password_store_with<S, FSocket, FProbe>(
    platform: Platform,
    command_line: &mut dyn LinuxPasswordStoreCommandLine,
    env: &EnvSnapshot,
    argv: &[S],
    is_unix_socket: FSocket,
    run_probe: FProbe,
) -> Option<LinuxPasswordStoreBackend>
where
    S: AsRef<str>,
    FSocket: FnMut(&str) -> bool,
    FProbe: FnMut(&str, &[String], &BTreeMap<String, String>) -> DbusProbeCommandResult,
{
    let backend = resolve_linux_password_store_with(platform, command_line, env, argv, is_unix_socket, run_probe)?;
    command_line.append_switch("password-store", Some(backend.as_str()));
    Some(backend)
}

/// Production `applyLinuxPasswordStore` using live socket stat and D-Bus CLI probe.
pub fn apply_linux_password_store<S: AsRef<str>>(
    platform: Platform,
    command_line: &mut dyn LinuxPasswordStoreCommandLine,
    env: &EnvSnapshot,
    argv: &[S],
) -> Option<LinuxPasswordStoreBackend> {
    apply_linux_password_store_with(platform, command_line, env, argv, default_is_unix_socket, default_run_probe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeCommandLine {
        switches: BTreeMap<String, String>,
    }

    impl LinuxCommandLineLike for FakeCommandLine {
        fn has_switch(&self, name: &str) -> bool {
            self.switches.contains_key(name)
        }
        fn get_switch_value(&self, name: &str) -> String {
            self.switches.get(name).cloned().unwrap_or_default()
        }
    }

    impl LinuxPasswordStoreCommandLine for FakeCommandLine {
        fn append_switch(&mut self, name: &str, value: Option<&str>) {
            self.switches.insert(name.to_owned(), value.unwrap_or_default().to_owned());
        }
    }

    #[test]
    fn display_backend_honors_ozone_platform_and_session_indicators() {
        let wayland_env = EnvSnapshot::from_pairs([("XDG_SESSION_TYPE", "wayland")]);
        let x11_env = EnvSnapshot::from_pairs([("XDG_SESSION_TYPE", "x11")]);
        let empty: [&str; 0] = [];
        assert_eq!(resolve_linux_display_backend(&wayland_env, Some(&empty), None, None), LinuxDisplayBackend::Wayland);
        assert_eq!(resolve_linux_display_backend(&x11_env, Some(&empty), None, None), LinuxDisplayBackend::X11);
        assert_eq!(
            resolve_linux_display_backend(&wayland_env, Some(&["--ozone-platform=x11"]), None, None),
            LinuxDisplayBackend::X11
        );
        assert_eq!(
            resolve_linux_display_backend(
                &x11_env,
                Some(&["--ozone-platform", "wayland", "--", "--ozone-platform=x11"]),
                None,
                None
            ),
            LinuxDisplayBackend::Wayland
        );
        // OZONE_PLATFORM env and --ozone-platform-hint are ignored (not Chromium selectors).
        let hint_env = EnvSnapshot::from_pairs([("OZONE_PLATFORM", "wayland"), ("XDG_SESSION_TYPE", "x11")]);
        assert_eq!(
            resolve_linux_display_backend(&hint_env, Some(&["--ozone-platform-hint=wayland"]), None, None),
            LinuxDisplayBackend::X11
        );
    }

    #[test]
    fn hyprland_selects_gnome_libsecret_via_dbus_probe_and_skips_recognized_desktops() {
        let hyprland = EnvSnapshot::from_pairs([
            ("XDG_CURRENT_DESKTOP", "Hyprland"),
            ("DBUS_SESSION_BUS_ADDRESS", "tcp:host=evil;unix:path=/run/user/1000/bus"),
        ]);
        assert!(!is_chromium_recognized_linux_desktop(&hyprland));
        assert_eq!(
            resolve_linux_session_bus_address(&hyprland, |_| false),
            Some("unix:path=/run/user/1000/bus".to_owned())
        );

        let mut cl = FakeCommandLine::default();
        let empty: [&str; 0] = [];
        let selected = apply_linux_password_store_with(
            Platform::Linux,
            &mut cl,
            &hyprland,
            &empty,
            |_| false,
            |tool, args, probe_env| {
                assert_eq!(
                    probe_env.get("DBUS_SESSION_BUS_ADDRESS").map(String::as_str),
                    Some("unix:path=/run/user/1000/bus")
                );
                if tool == "dbus-send" {
                    return DbusProbeCommandResult {
                        status: None,
                        stdout: String::new(),
                        error_code: Some("ENOENT".to_owned()),
                    };
                }
                if args.iter().any(|a| a.ends_with("ListNames")) {
                    DbusProbeCommandResult {
                        status: Some(0),
                        stdout: "(['org.freedesktop.DBus'],)".to_owned(),
                        error_code: None,
                    }
                } else {
                    DbusProbeCommandResult {
                        status: Some(0),
                        stdout: "(['org.freedesktop.secrets', 'org.kde.kwalletd6'],)".to_owned(),
                        error_code: None,
                    }
                }
            },
        );
        assert_eq!(selected, Some(LinuxPasswordStoreBackend::GnomeLibsecret));
        assert_eq!(cl.get_switch_value("password-store"), "gnome-libsecret");

        // Recognized desktop (KDE / GNOME) is left untouched.
        let kde = EnvSnapshot::from_pairs([("XDG_CURRENT_DESKTOP", "KDE"), ("XDG_RUNTIME_DIR", "/run/user/1000")]);
        assert!(is_chromium_recognized_linux_desktop(&kde));
        let mut cl_kde = FakeCommandLine::default();
        assert_eq!(
            apply_linux_password_store_with(
                Platform::Linux,
                &mut cl_kde,
                &kde,
                &empty,
                |_| true,
                |_, _, _| panic!("should not probe")
            ),
            None
        );

        // Explicit --password-store in argv is respected and never overridden.
        let mut cl_explicit = FakeCommandLine::default();
        assert_eq!(
            apply_linux_password_store_with(
                Platform::Linux,
                &mut cl_explicit,
                &hyprland,
                &["--password-store=kwallet6"],
                |_| true,
                |_, _, _| panic!("should not probe")
            ),
            None
        );
    }

    #[test]
    fn runtime_dir_bus_fallback_encodes_socket_path() {
        let env = EnvSnapshot::from_pairs([("XDG_RUNTIME_DIR", "/run/user/1000")]);
        assert_eq!(
            resolve_linux_session_bus_address(&env, |p| p == "/run/user/1000/bus"),
            Some("unix:path=/run/user/1000/bus".to_owned())
        );
        assert_eq!(resolve_linux_session_bus_address(&env, |_| false), None);

        let tcp_only = EnvSnapshot::from_pairs([("DBUS_SESSION_BUS_ADDRESS", "tcp:host=127.0.0.1,port=9999")]);
        assert_eq!(resolve_linux_session_bus_address(&tcp_only, |_| true), None);
    }
}
