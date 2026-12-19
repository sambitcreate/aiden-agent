//! `main/services/repository-identity.ts`: the credential-free repository identity hosts share.
//!
//! Two computers with the same checkout derive the same `canonical_key`, so a controller can group
//! one repository's workspaces across hosts. Nothing here runs Git or reads the filesystem: the
//! inputs come from the Git service's cache.

use std::path::{Component, Path};

/// `RepositoryIdentity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryIdentity {
    /// `host/owner/name`: lowercase host, no scheme, port, userinfo, query or `.git`.
    pub canonical_key: String,
    /// POSIX path of the workspace folder inside the repository; `""` at the root.
    pub relative_path: String,
}

const MAX_URL_LENGTH: usize = 2_048;
const MAX_KEY_LENGTH: usize = 512;
const MAX_HOST_LABEL_LENGTH: usize = 63;
const MAX_PATH_SEGMENT_LENGTH: usize = 255;
const NETWORK_SCHEMES: [&str; 6] = ["https", "http", "ssh", "git", "git+ssh", "ssh+git"];

fn is_host(host: &str) -> bool {
    host.split('.').all(|label| {
        let bytes = label.as_bytes();
        (1..=MAX_HOST_LABEL_LENGTH).contains(&bytes.len())
            && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
            && bytes.first() != Some(&b'-')
            && bytes.last() != Some(&b'-')
    })
}

fn is_path_segment(segment: &str) -> bool {
    (1..=MAX_PATH_SEGMENT_LENGTH).contains(&segment.len())
        && segment.bytes().all(|b| b.is_ascii_alphanumeric() || b"._~+-".contains(&b))
}

fn canonical_path(raw: &str) -> Option<String> {
    let mut segments: Vec<&str> = raw.split('/').filter(|segment| !segment.is_empty()).collect();
    let last = segments.last_mut()?;
    *last = last.strip_suffix(".git").unwrap_or(last);
    let safe = segments.iter().all(|segment| *segment != "." && *segment != ".." && is_path_segment(segment));
    safe.then(|| segments.join("/"))
}

/// `decodeURIComponent`: `None` for a malformed escape or bytes that are not UTF-8.
fn percent_decoded(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let high = char::from(bytes.next()?).to_digit(16)?;
        let low = char::from(bytes.next()?).to_digit(16)?;
        out.push(u8::try_from(high * 16 + low).ok()?);
    }
    String::from_utf8(out).ok()
}

/// A URL parser's dot-segment removal: `/a/./b/../c` is `/a/c`, with `%2e` read as `.`.
fn without_dot_segments(path: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment.to_ascii_lowercase().replace("%2e", ".").as_str() {
            "." => {}
            ".." => {
                kept.pop();
            }
            _ => kept.push(segment),
        }
    }
    kept.join("/")
}

/// The host and decoded path of `scheme://[userinfo@]host[:port]/path`. Userinfo, port, query and
/// fragment are dropped, never returned.
fn network_url_parts(value: &str) -> Option<(String, String)> {
    let (scheme, rest) = value.split_once("://")?;
    if !NETWORK_SCHEMES.iter().any(|known| scheme.eq_ignore_ascii_case(known)) {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (authority, path) = rest.find('/').map_or((rest, ""), |at| rest.split_at(at));
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, host_port)| host_port);
    let host = match host_port.split_once(':') {
        Some((host, port)) => {
            if !port.is_empty() && (!port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err()) {
                return None;
            }
            host
        }
        None => host_port,
    };
    Some((host.to_ascii_lowercase(), percent_decoded(&without_dot_segments(path))?))
}

/// The host and path of an scp-like `[user@]host:path`. `::` marks a transport helper (`ext::`).
fn scp_parts(value: &str) -> Option<(String, String)> {
    let (authority, path) = value.split_once(':')?;
    if path.is_empty() || path.starts_with(':') || authority.contains('/') {
        return None;
    }
    let host = match authority.split_once('@') {
        Some((user, host)) if !user.is_empty() && !host.contains('@') => host,
        Some(_) => return None,
        None => authority,
    };
    Some((host.to_ascii_lowercase(), path.to_owned()))
}

/// `canonicalRepositoryKey`: the canonical key for a remote URL, or `None` for anything that is not
/// a network remote (local paths, `file:`, transport helpers) or does not normalize safely.
/// Credentials never survive.
#[must_use]
pub fn canonical_repository_key(url: &str) -> Option<String> {
    let value = url.trim();
    if value.is_empty()
        || value.encode_utf16().count() > MAX_URL_LENGTH
        || value.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\')
        || value.starts_with(['/', '.', '~'])
    {
        return None;
    }
    // `C:/src/aiden`.
    if matches!(value.as_bytes(), [drive, b':', b'/', ..] if drive.is_ascii_alphabetic()) {
        return None;
    }
    let (host, raw_path) = if value.contains("://") { network_url_parts(value)? } else { scp_parts(value)? };
    if !is_host(&host) {
        return None;
    }
    let key = format!("{host}/{}", canonical_path(&raw_path)?);
    (key.len() <= MAX_KEY_LENGTH).then_some(key)
}

/// `repositoryRelativePath`: the workspace folder's path inside its repository, `/`-separated and
/// `""` at the root. `None` when the folder is outside the repository.
#[must_use]
pub fn repository_relative_path(top_level: &Path, folder_path: &Path) -> Option<String> {
    let relative = folder_path.strip_prefix(top_level).ok()?;
    let mut segments = Vec::new();
    for component in relative.components() {
        let Component::Normal(segment) = component else { return None };
        segments.push(segment.to_str()?);
    }
    Some(segments.join("/"))
}

/// `primaryRemoteUrl`: the remote a repository is known by in `git remote -v`: `origin`, else its
/// only remote.
#[must_use]
pub fn primary_remote_url(remote_verbose: &str) -> Option<String> {
    let mut fetch_urls: Vec<(&str, &str)> = Vec::new();
    for line in remote_verbose.lines() {
        let Some((name, rest)) = line.trim_end().split_once('\t') else { continue };
        let Some(url) = rest.strip_suffix(" (fetch)") else { continue };
        let is_word = |text: &str| !text.is_empty() && !text.contains(char::is_whitespace);
        if is_word(name) && is_word(url) && !fetch_urls.iter().any(|(known, _)| *known == name) {
            fetch_urls.push((name, url));
        }
    }
    let origin = fetch_urls.iter().find(|(name, _)| *name == "origin");
    let (_, url) = match (origin, fetch_urls.as_slice()) {
        (Some(origin), _) => origin,
        (None, [only]) => only,
        (None, _) => return None,
    };
    Some((*url).to_owned())
}
