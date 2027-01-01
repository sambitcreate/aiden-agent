//! `renderer/lib/browser-link-routing.ts`: link routing between the in-app browser, system browser,
//! ask dialog, and local workspace files/previews.

use serde::{Deserialize, Serialize};
use url::Url;

/// `BrowserLinkOpening` (`renderer/shared/browser.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserLinkOpening {
    /// Ask the person before opening a link.
    #[default]
    Ask,
    /// Open links in Aiden's in-app browser panel.
    Browser,
    /// Open links in the system browser.
    External,
}

impl BrowserLinkOpening {
    /// Parse from wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ask" => Some(Self::Ask),
            "browser" => Some(Self::Browser),
            "external" => Some(Self::External),
            _ => None,
        }
    }

    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Browser => "browser",
            Self::External => "external",
        }
    }
}

/// `LinkModifiers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LinkModifiers {
    /// Command / Meta key.
    pub meta_key: bool,
    /// Control key.
    pub ctrl_key: bool,
}

/// `LinkRouteInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRouteInput<'a> {
    /// Raw `href` string.
    pub href: &'a str,
    /// Click modifiers.
    pub modifiers: LinkModifiers,
    /// Saved link-opening preference.
    pub preference: BrowserLinkOpening,
    /// Whether an in-app browser surface is available and unblocked for a workspace.
    pub browser_available: bool,
    /// `data-link-target="external"`.
    pub force_external: bool,
    /// `aiden-ui` / restricted Markdown (always ask, never remember).
    pub force_prompt: bool,
    /// Active workspace folder path, for resolving workspace files.
    pub workspace_folder: Option<&'a str>,
}

/// `LinkRoute`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkRoute {
    /// Open in Aiden's in-app browser panel.
    Browser {
        /// Normalized URL.
        url: String,
    },
    /// Open in the system browser or default mail handler.
    External {
        /// Normalized URL.
        url: String,
    },
    /// Show the confirmation dialog.
    Ask {
        /// Normalized URL.
        url: String,
        /// Whether "Remember my choice" is offered.
        remember: bool,
        /// Whether "Open in Aiden browser" is offered.
        in_app: bool,
    },
    /// Local file or folder link.
    File {
        /// Decoded path handed to the Aiden browser when previewing.
        path: String,
        /// True for `.html`, `.htm`, `.pdf`.
        preview: bool,
        /// Workspace-relative path (`""` for workspace root) or `None` when outside.
        workspace_path: Option<String>,
    },
}

/// `isLoopbackHost`.
pub fn is_loopback_host(hostname: &str) -> bool {
    let lower = hostname.to_ascii_lowercase();
    let host = lower.strip_prefix('[').unwrap_or(&lower);
    let host = host.strip_suffix(']').unwrap_or(host);
    if host == "localhost" || host.ends_with(".localhost") || host == "::1" || host == "0.0.0.0" {
        return true;
    }
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts[1..].iter().all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
}

fn web_url(href: &str) -> Option<Url> {
    let lower = href.get(..8).map(str::to_ascii_lowercase).unwrap_or_else(|| href.to_ascii_lowercase());
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    let url = Url::parse(href).ok()?;
    let host = url.host_str()?;
    if host.is_empty() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    Some(url)
}

fn is_bare_file_line(href: &str) -> bool {
    // /^[\w-][\w.-]*\.[a-z\d]+:\d+(?::\d+)?$/i
    let Some((path, rest)) = href.split_once(':') else { return false };
    let mut line_parts = rest.split(':');
    let Some(line) = line_parts.next() else { return false };
    if line.is_empty() || !line.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if let Some(col) = line_parts.next()
        && (col.is_empty() || !col.bytes().all(|b| b.is_ascii_digit()) || line_parts.next().is_some())
    {
        return false;
    }
    let bytes = path.as_bytes();
    if bytes.is_empty() || !(bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_' || bytes[0] == b'-') {
        return false;
    }
    let Some((stem, ext)) = path.rsplit_once('.') else { return false };
    if ext.is_empty() || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    stem.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn strip_line_suffix(path: &str) -> &str {
    // /:\d+(?::\d+)?$/
    let bytes = path.as_bytes();
    let mut end = bytes.len();
    for _ in 0..2 {
        let mut i = end;
        while i > 0 && bytes[i - 1].is_ascii_digit() {
            i -= 1;
        }
        if i < end && i > 0 && bytes[i - 1] == b':' {
            end = i - 1;
        } else {
            break;
        }
    }
    &path[..end]
}

fn is_preview_extension(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".html") || lower.ends_with(".htm") || lower.ends_with(".pdf")
}

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// `isLocalFileHref`.
pub fn is_local_file_href(href: &str) -> bool {
    starts_with_ci(href, "file:") || is_bare_file_line(href)
}

fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let text = std::str::from_utf8(hex).ok()?;
            let val = u8::from_str_radix(text, 16).ok()?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn has_scheme_or_anchor_prefix(href: &str) -> bool {
    if href.starts_with('#') || href.starts_with("//") {
        return true;
    }
    let bytes = href.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    for &b in &bytes[1..] {
        if b == b':' {
            return true;
        }
        if !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-')) {
            return false;
        }
    }
    false
}

fn href_path(href: &str) -> Option<String> {
    if starts_with_ci(href, "file:") {
        let url = Url::parse(href).ok()?;
        if let Some(host) = url.host_str()
            && !host.is_empty()
            && !host.eq_ignore_ascii_case("localhost")
        {
            return None;
        }
        let decoded = percent_decode(url.path())?;
        let bytes = decoded.as_bytes();
        if bytes.len() >= 4
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
            && bytes[3] == b'/'
        {
            return Some(decoded[1..].to_owned());
        }
        return Some(decoded);
    }
    if !is_bare_file_line(href) && has_scheme_or_anchor_prefix(href) {
        return None;
    }
    let raw = href.split(['?', '#']).next().unwrap_or("");
    if raw.is_empty() {
        return None;
    }
    percent_decode(raw)
}

fn is_absolute_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/')
}

/// `workspaceRelativePath`.
pub fn workspace_relative_path(path: &str, folder: Option<&str>) -> Option<String> {
    let normalized = path.replace('\\', "/");
    let mut rest = normalized.as_str();
    if is_absolute_path(rest) {
        let root_owned = folder?.replace('\\', "/");
        let root = root_owned.trim_end_matches('/');
        if root.is_empty() || (rest != root && !rest.starts_with(&format!("{root}/"))) {
            return None;
        }
        rest = &rest[root.len()..];
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment != ".." {
            segments.push(segment);
        } else {
            segments.pop()?;
        }
    }
    Some(segments.join("/"))
}

fn has_file_extension(path: &str) -> bool {
    let last = path.rsplit('/').next().unwrap_or("");
    last.contains('.')
}

fn file_route(href: &str, workspace_folder: Option<&str>) -> Option<LinkRoute> {
    let decoded = href_path(href)?;
    let path = strip_line_suffix(&decoded).to_owned();
    let workspace_path = if path.starts_with('~') { None } else { workspace_relative_path(&path, workspace_folder) };
    if workspace_path.is_none()
        && is_absolute_path(&path)
        && !starts_with_ci(href, "file:")
        && !has_file_extension(&path)
    {
        return None;
    }
    let preview = is_preview_extension(&path);
    Some(LinkRoute::File { path, preview, workspace_path })
}

/// `resolveLinkOpen`.
pub fn resolve_link_open(input: &LinkRouteInput<'_>) -> Option<LinkRoute> {
    if starts_with_ci(input.href, "mailto:") {
        let url = Url::parse(input.href).ok()?.as_str().to_owned();
        // Rust-only: a link in someone's PDF says where it goes before the mail app opens.
        return Some(if input.force_prompt && !input.force_external {
            LinkRoute::Ask { url, remember: false, in_app: false }
        } else {
            LinkRoute::External { url }
        });
    }
    let Some(url) = web_url(input.href) else {
        return if input.browser_available { file_route(input.href, input.workspace_folder) } else { None };
    };
    let url_str = url.as_str().to_owned();
    let flip = input.modifiers.meta_key || input.modifiers.ctrl_key;
    if input.force_external {
        return Some(LinkRoute::External { url: url_str });
    }
    if input.force_prompt {
        return if flip {
            Some(LinkRoute::External { url: url_str })
        } else {
            Some(LinkRoute::Ask { url: url_str, remember: false, in_app: input.browser_available })
        };
    }
    if !input.browser_available {
        return Some(LinkRoute::External { url: url_str });
    }
    let host = url.host_str().unwrap_or("");
    let base = if is_loopback_host(host) { BrowserLinkOpening::Browser } else { input.preference };
    if flip {
        return match base {
            BrowserLinkOpening::External => Some(LinkRoute::Browser { url: url_str }),
            BrowserLinkOpening::Ask | BrowserLinkOpening::Browser => Some(LinkRoute::External { url: url_str }),
        };
    }
    match base {
        BrowserLinkOpening::Ask => Some(LinkRoute::Ask { url: url_str, remember: true, in_app: true }),
        BrowserLinkOpening::Browser => Some(LinkRoute::Browser { url: url_str }),
        BrowserLinkOpening::External => Some(LinkRoute::External { url: url_str }),
    }
}
