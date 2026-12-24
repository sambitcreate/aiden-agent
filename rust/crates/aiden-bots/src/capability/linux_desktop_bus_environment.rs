//! Port of `main/services/linux-desktop-bus-environment.ts` (`#1080`).

use std::collections::BTreeMap;

use regex::Regex;

const PATH: &str = "/usr/bin:/bin";
const LANG: &str = "C.UTF-8";
const LC_ALL: &str = "C.UTF-8";
const MAX_ENVIRONMENT_VALUE_CHARS: usize = 4_096;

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

fn is_absolute(value: &str) -> bool {
    value.starts_with('/')
}

fn has_only_printable_characters(value: &str) -> bool {
    value.chars().all(|character| character as u32 >= 32 && character as u32 != 127)
}

fn valid_environment_value(value: &str) -> bool {
    !value.is_empty() && value.chars().count() <= MAX_ENVIRONMENT_VALUE_CHARS
}

fn valid_single_bus_address(value: &str) -> bool {
    let Ok(pattern) = Regex::new(
        r"^unix:(?:path=/|abstract=)[A-Za-z0-9_./-]*(?:%[a-fA-F0-9]{2}[A-Za-z0-9_./-]*)*(?:,guid=[a-fA-F0-9]{32})?$",
    ) else {
        return false;
    };
    valid_environment_value(value) && pattern.is_match(value)
}

/// Keep only the individually valid local Unix entries from a semicolon-separated D-Bus session
/// address list, dropping remote transports or malformed escaping (`#1080`).
fn local_session_bus_addresses(bus: Option<&str>) -> Option<String> {
    let bus = bus?;
    if !valid_environment_value(bus) {
        return None;
    }
    let local: Vec<&str> =
        bus.split(';').filter(|entry| !entry.is_empty() && valid_single_bus_address(entry)).collect();
    if local.is_empty() { None } else { Some(local.join(";")) }
}

fn default_socket_exists(candidate_path: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::symlink_metadata(candidate_path).is_ok_and(|meta| meta.file_type().is_socket())
    }
    #[cfg(not(unix))]
    {
        let _ = candidate_path;
        false
    }
}

/// `linuxDesktopBusEnvironment` with an injectable socket-existence probe for deterministic tests.
pub fn linux_desktop_bus_environment_with_socket_check<F>(
    source: &BTreeMap<String, String>,
    mut socket_exists: F,
) -> BTreeMap<String, String>
where
    F: FnMut(&str) -> bool,
{
    let mut environment = BTreeMap::new();
    environment.insert("PATH".to_owned(), PATH.to_owned());
    environment.insert("LANG".to_owned(), LANG.to_owned());
    environment.insert("LC_ALL".to_owned(), LC_ALL.to_owned());
    if let Some(runtime_dir) = source.get("XDG_RUNTIME_DIR")
        && valid_environment_value(runtime_dir)
        && is_absolute(runtime_dir)
        && has_only_printable_characters(runtime_dir)
        && normalize_posix(runtime_dir) == *runtime_dir
    {
        environment.insert("XDG_RUNTIME_DIR".to_owned(), runtime_dir.clone());
    }
    let raw_bus = source.get("DBUS_SESSION_BUS_ADDRESS").map(String::as_str);
    if let Some(bus) = local_session_bus_addresses(raw_bus) {
        environment.insert("DBUS_SESSION_BUS_ADDRESS".to_owned(), bus);
    } else if raw_bus.is_none_or(|b| b.trim().is_empty())
        && let Some(runtime_dir) = environment.get("XDG_RUNTIME_DIR").cloned()
    {
        let trimmed = runtime_dir.trim_end_matches('/');
        let candidate_socket = if trimmed.is_empty() { "/bus".to_owned() } else { format!("{trimmed}/bus") };
        let derived = format!("unix:path={candidate_socket}");
        if valid_single_bus_address(&derived) && socket_exists(&candidate_socket) {
            environment.insert("DBUS_SESSION_BUS_ADDRESS".to_owned(), derived);
        }
    }
    environment
}

/// `linuxDesktopBusEnvironment`: keep only the local desktop bus address (or fall back to
/// `$XDG_RUNTIME_DIR/bus` when `DBUS_SESSION_BUS_ADDRESS` is unset/blank and the socket exists).
pub fn linux_desktop_bus_environment(source: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    linux_desktop_bus_environment_with_socket_check(source, default_socket_exists)
}
