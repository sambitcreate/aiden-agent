//! The header that lets a local file's preview read what the person approved, on exactly the requests
//! that may carry it.

use std::sync::{Arc, Mutex};

use cef::{CefString, Frame, ImplFrame, ImplRequest, Request};

/// `X-Aiden-Preview-Authorization` (`BROWSER_PREVIEW_AUTH_HEADER` in files.ts).
const PREVIEW_AUTH_HEADER: &str = "X-Aiden-Preview-Authorization";

/// One live file-preview listener the host serves (`BrowserFileService` lease): its workspace,
/// loopback origin, bearer token, and the exact `/`-joined decoded routes it serves.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewGrant {
    pub workspace_id: String,
    pub origin: String,
    pub token: String,
    #[serde(default)]
    pub routes: Vec<String>,
}

/// The engine's grant table, replaced whole by `preview_grants_set`.
pub type PreviewGrants = Arc<Mutex<Vec<PreviewGrant>>>;

/// `request_segments` (files.ts `requestSegments`): the decoded path segments of a preview URL, or
/// `None` for a path a preview never serves.
fn preview_route(path: &str) -> Option<String> {
    if !path.starts_with('/') || path.starts_with("//") || path.len() > 8192 {
        return None;
    }
    let mut segments = Vec::new();
    for part in path[1..].split('/') {
        let bytes = part.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                decoded.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            } else {
                decoded.push(bytes[i]);
                i += 1;
            }
        }
        let segment = String::from_utf8(decoded).ok()?;
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains(['/', '\\', '\0']) {
            return None;
        }
        segments.push(segment);
    }
    Some(segments.join("/"))
}

/// `browserFileService.authorizationForRequest(workspaceId, url, frame.origin)`: a token only for
/// a same-origin request, without credentials, to a route the workspace's grant serves.
fn preview_authorization(grants: &[PreviewGrant], workspace_id: &str, url: &str, frame_origin: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let origin = parsed.origin().ascii_serialization();
    if origin != frame_origin || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let route = preview_route(parsed.path())?;
    grants
        .iter()
        .find(|g| g.workspace_id == workspace_id && g.origin == origin && g.routes.contains(&route))
        .map(|g| g.token.clone())
}

/// `browserPreviewRequestHeaders(details.requestHeaders, authorization)`: no page can send or
/// replay the preview header or the `aiden_preview_` cookies; only a granted request carries it.
///
/// `inherited_origin`: the origin of an empty document in `frame`, its opener's (`frame.origin`).
pub fn rewrite_preview_headers(
    request: &mut Request,
    frame: Option<&Frame>,
    inherited_origin: Option<String>,
    workspace_id: &str,
    grants: &PreviewGrants,
) {
    let url = CefString::from(&request.url()).to_string();
    let frame_url = frame.map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
    let frame_origin = if frame_url.is_empty() || frame_url == "about:blank" { inherited_origin } else { None }
        .or_else(|| url::Url::parse(&frame_url).ok().map(|u| u.origin().ascii_serialization()))
        .unwrap_or_default();
    let authorization = if workspace_id.is_empty() {
        None
    } else {
        let grants = grants.lock().unwrap_or_else(|e| e.into_inner());
        preview_authorization(&grants, workspace_id, &url, &frame_origin)
    };
    let mut headers = cef::CefStringMultimap::new();
    request.header_map(Some(&mut headers));
    let mut rewritten = cef::CefStringMultimap::new();
    let mut changed = authorization.is_some();
    for (name, values) in headers {
        for value in values {
            if name.eq_ignore_ascii_case(PREVIEW_AUTH_HEADER) {
                changed = true;
                continue;
            }
            if name.eq_ignore_ascii_case("cookie") {
                let retained: Vec<&str> =
                    value.split(';').map(str::trim).filter(|p| !p.starts_with("aiden_preview_")).collect();
                let retained = retained.join("; ");
                if retained != value {
                    changed = true;
                }
                if !retained.is_empty() {
                    rewritten.append(&name, &retained);
                }
                continue;
            }
            rewritten.append(&name, &value);
        }
    }
    if let Some(token) = authorization {
        rewritten.append(PREVIEW_AUTH_HEADER, &token);
    }
    if changed {
        request.set_header_map(Some(&mut rewritten));
    }
}
