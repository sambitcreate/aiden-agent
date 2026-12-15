//! Port of `main/services/linux-desktop-bus-environment.ts`.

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

fn valid_bus_address(value: &str) -> bool {
    let Ok(pattern) = Regex::new(
        r"^unix:(?:path=/|abstract=)[A-Za-z0-9_./-]*(?:%[a-fA-F0-9]{2}[A-Za-z0-9_./-]*)*(?:,guid=[a-fA-F0-9]{32})?$",
    ) else {
        return false;
    };
    valid_environment_value(value) && pattern.is_match(value)
}

/// `linuxDesktopBusEnvironment`: keep only the local desktop bus address.
pub fn linux_desktop_bus_environment(source: &BTreeMap<String, String>) -> BTreeMap<String, String> {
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
    if let Some(bus) = source.get("DBUS_SESSION_BUS_ADDRESS")
        && valid_bus_address(bus)
    {
        environment.insert("DBUS_SESSION_BUS_ADDRESS".to_owned(), bus.clone());
    }
    environment
}
