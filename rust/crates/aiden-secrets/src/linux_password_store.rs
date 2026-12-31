//! Port of `main/linux-password-store.ts` (`#1077`).
//!
//! Selects a keyring-backed password store on Linux sessions Chromium's `os_crypt` does not
//! recognize (such as Hyprland and other tiling Wayland compositors), so saved keys do not fall back
//! to the unencrypted `basic_text` store. `main/linux-display-backend-core.ts` picks Chromium's Ozone
//! platform; Rune picks its own window system, so only the parts Aiden itself asks about are ported,
//! where they are asked (`aiden_shell_core::quick_chat`, `aiden_voice::paste_linux`).
//!
//! port-of: main/linux-password-store.test.ts

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::time::Duration;

use aiden_core::{BoundedCommandError, EnvSnapshot, Platform, run_bounded_command};

const DBUS_PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const DBUS_PROBE_MAX_BUFFER_BYTES: u64 = 256 * 1024;

/// `readCliSwitchValue`: reads the last occurrence of `--<switch>=<value>` or `--<switch> <value>`
/// before any `--` terminator.
fn read_cli_switch_value<S: AsRef<str>>(argv: &[S], switch_name: &str) -> Option<String> {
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
fn is_chromium_recognized_linux_desktop(env: &EnvSnapshot) -> bool {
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
            encoded.push_str(&format!("%{b:02X}"));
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
fn resolve_linux_session_bus_address<F>(env: &EnvSnapshot, mut is_unix_socket: F) -> Option<String>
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
fn select_backend_from_dbus_names_output(output: &str) -> Option<&'static str> {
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
        return Some("gnome-libsecret");
    }
    if tokens.contains("org.kde.kwalletd6") {
        return Some("kwallet6");
    }
    if tokens.contains("org.kde.kwalletd5") {
        return Some("kwallet5");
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

fn default_run_probe(
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
) -> Result<String, BoundedCommandError> {
    run_bounded_command(
        Command::new(command).args(args).env_clear().envs(env),
        DBUS_PROBE_TIMEOUT,
        DBUS_PROBE_MAX_BUFFER_BYTES,
    )
}

/// `probeLinuxSecretServiceBackend`.
fn probe_linux_secret_service_backend<F>(
    bus_address: &str,
    source_env: &EnvSnapshot,
    mut run_probe: F,
) -> Option<&'static str>
where
    F: FnMut(&str, &[String], &BTreeMap<String, String>) -> Result<String, BoundedCommandError>,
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
        let active = match run_probe(tool, &dbus_probe_args(tool, "ListNames"), &probe_env) {
            Err(BoundedCommandError::NotInstalled) => continue,
            Err(BoundedCommandError::Failed) => return None,
            Ok(active) => active,
        };
        if let Some(backend) = select_backend_from_dbus_names_output(&active) {
            return Some(backend);
        }
        let activatable = run_probe(tool, &dbus_probe_args(tool, "ListActivatableNames"), &probe_env).ok()?;
        return select_backend_from_dbus_names_output(&activatable);
    }
    None
}

/// `applyLinuxPasswordStore`: the `--password-store` value this launch runs with, resolved once. An
/// explicit argument wins; on a desktop Chromium does not know, the keyring the session bus offers.
/// `None` leaves the choice to the desktop ([`crate::LinuxBackend::select`]).
pub fn resolve_linux_password_store<S: AsRef<str>>(
    platform: Platform,
    env: &EnvSnapshot,
    argv: &[S],
) -> Option<String> {
    resolve_linux_password_store_with(platform, env, argv, default_is_unix_socket, default_run_probe)
}

fn resolve_linux_password_store_with<S, FSocket, FProbe>(
    platform: Platform,
    env: &EnvSnapshot,
    argv: &[S],
    is_unix_socket: FSocket,
    run_probe: FProbe,
) -> Option<String>
where
    S: AsRef<str>,
    FSocket: FnMut(&str) -> bool,
    FProbe: FnMut(&str, &[String], &BTreeMap<String, String>) -> Result<String, BoundedCommandError>,
{
    if platform != Platform::Linux {
        return None;
    }
    if let Some(explicit) = read_cli_switch_value(argv, "password-store") {
        return Some(explicit);
    }
    if is_chromium_recognized_linux_desktop(env) {
        return None;
    }
    let address = resolve_linux_session_bus_address(env, is_unix_socket)?;
    probe_linux_secret_service_backend(&address, env, run_probe).map(str::to_owned)
}

/// The session bus the Secret Service is reached on: the first local address of
/// `DBUS_SESSION_BUS_ADDRESS`, else `$XDG_RUNTIME_DIR/bus`.
pub fn linux_session_bus_address(env: &EnvSnapshot) -> Option<String> {
    resolve_linux_session_bus_address(env, default_is_unix_socket)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LinuxBackend;

    /// The backend Safe Storage ends up with.
    fn backend(
        platform: Platform,
        env: &EnvSnapshot,
        argv: &[&str],
        is_unix_socket: impl FnMut(&str) -> bool,
        run_probe: impl FnMut(&str, &[String], &BTreeMap<String, String>) -> Result<String, BoundedCommandError>,
    ) -> LinuxBackend {
        let store = resolve_linux_password_store_with(platform, env, argv, is_unix_socket, run_probe);
        LinuxBackend::select(env, store.as_deref())
    }

    fn hyprland() -> EnvSnapshot {
        EnvSnapshot::from_pairs([
            ("XDG_CURRENT_DESKTOP", "Hyprland"),
            ("DBUS_SESSION_BUS_ADDRESS", "tcp:host=evil;unix:path=/run/user/1000/bus"),
        ])
    }

    fn unused(_: &str, _: &[String], _: &BTreeMap<String, String>) -> Result<String, BoundedCommandError> {
        panic!("must not probe")
    }

    /// ts: D-Bus name parsing matches exact Secret Service and KWallet names across tool output formats
    #[test]
    fn hyprland_takes_the_keyring_the_session_bus_offers() {
        let mut asked = Vec::new();
        let selected = backend(
            Platform::Linux,
            &hyprland(),
            &["aiden-agent"],
            |_| false,
            |tool, args, env| {
                // Only the local address of the list reaches the probe.
                assert_eq!(
                    env.get("DBUS_SESSION_BUS_ADDRESS").map(String::as_str),
                    Some("unix:path=/run/user/1000/bus")
                );
                asked.push(tool.to_owned());
                if tool == "dbus-send" {
                    return Err(BoundedCommandError::NotInstalled);
                }
                Ok(if args.iter().any(|a| a.ends_with(".ListNames")) {
                    "(['org.freedesktop.DBus', 'org.freedesktop.secrets.evil'],)".to_owned()
                } else {
                    "(['org.freedesktop.secrets', 'org.kde.kwalletd6'],)".to_owned()
                })
            },
        );
        assert_eq!(selected, LinuxBackend::GnomeLibsecret);
        assert_eq!(asked, ["dbus-send", "gdbus", "gdbus"]);
    }

    /// ts: skips probing when --password-store is explicit, off Linux, or on recognized desktops
    #[test]
    fn an_explicit_store_and_a_recognized_desktop_are_never_probed() {
        for argv in
            [&["aiden-agent", "--password-store=kwallet6"][..], &["aiden-agent", "--password-store", "kwallet6"]]
        {
            assert_eq!(backend(Platform::Linux, &hyprland(), argv, |_| true, unused), LinuxBackend::Kwallet6);
        }
        let kde = EnvSnapshot::from_pairs([
            ("XDG_CURRENT_DESKTOP", "KDE"),
            ("KDE_SESSION_VERSION", "6"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]);
        assert_eq!(backend(Platform::Linux, &kde, &["a"], |_| true, unused), LinuxBackend::Kwallet6);
        assert_eq!(backend(Platform::MacOs, &hyprland(), &["a"], |_| true, unused), LinuxBackend::BasicText);
    }

    /// ts: fails closed without appending basic_text when D-Bus is unavailable or has no keyring
    #[test]
    fn a_session_without_an_answering_keyring_keeps_the_plain_store() {
        let select = |answer: Result<String, BoundedCommandError>| {
            backend(Platform::Linux, &hyprland(), &["a"], |_| false, |_, _, _| answer.clone())
        };
        assert_eq!(select(Err(BoundedCommandError::Failed)), LinuxBackend::BasicText);
        assert_eq!(select(Err(BoundedCommandError::NotInstalled)), LinuxBackend::BasicText);
        assert_eq!(select(Ok("(['org.freedesktop.DBus'],)".to_owned())), LinuxBackend::BasicText);
        let remote = hyprland().with("DBUS_SESSION_BUS_ADDRESS", "tcp:host=evil");
        assert_eq!(backend(Platform::Linux, &remote, &["a"], |_| true, unused), LinuxBackend::BasicText);
    }

    /// ts: session bus resolution honors DBUS_SESSION_BUS_ADDRESS and falls back to XDG_RUNTIME_DIR/bus
    #[test]
    fn runtime_dir_bus_fallback_encodes_socket_path() {
        let env = EnvSnapshot::from_pairs([("XDG_RUNTIME_DIR", "/run/user/1000")]);
        assert_eq!(
            resolve_linux_session_bus_address(&env, |p| p == "/run/user/1000/bus"),
            Some("unix:path=/run/user/1000/bus".to_owned())
        );
        assert_eq!(resolve_linux_session_bus_address(&env, |_| false), None);
        assert_eq!(
            resolve_linux_session_bus_address(&EnvSnapshot::from_pairs([("XDG_RUNTIME_DIR", "/run/a b")]), |_| true),
            Some("unix:path=/run/a%20b/bus".to_owned())
        );
    }
}
