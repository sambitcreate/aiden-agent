//! Host-owned Generative UI artifact limits and iframe containment constants
//! (`renderer/shared/generative-ui.ts`).

use url::Url;

/// `MAX_HTML_ARTIFACT_BYTES`.
pub const MAX_HTML_ARTIFACT_BYTES: usize = 512 * 1024;
/// `MAX_HTML_ARTIFACT_TITLE_CHARS`.
pub const MAX_HTML_ARTIFACT_TITLE_CHARS: usize = 120;
/// `MAX_HTML_ARTIFACTS_PER_RESPONSE`.
pub const MAX_HTML_ARTIFACTS_PER_RESPONSE: usize = 4;
/// `MAX_HTML_ARTIFACTS_PER_CHAT`.
pub const MAX_HTML_ARTIFACTS_PER_CHAT: usize = 40;
/// `MAX_HTML_ARTIFACT_BYTES_PER_CHAT`.
pub const MAX_HTML_ARTIFACT_BYTES_PER_CHAT: usize = 8 * 1024 * 1024;
/// `HTML_ARTIFACT_MIME_TYPE`.
pub const HTML_ARTIFACT_MIME_TYPE: &str = "text/html";

/// `RENDER_ARTIFACT_TOOL_NAME`.
pub const RENDER_ARTIFACT_TOOL_NAME: &str = "render_artifact";
/// `RENDER_UI_TOOL_NAME`.
pub const RENDER_UI_TOOL_NAME: &str = "render_ui";
/// `PREVIEW_VISUAL_TOOL_NAME`.
pub const PREVIEW_VISUAL_TOOL_NAME: &str = "preview_visual";
/// `VISUALIZE_GUIDE_TOOL_NAME`.
pub const VISUALIZE_GUIDE_TOOL_NAME: &str = "visualize_guide";
/// `VISUAL_TOOL_NAMES_WITH_GUIDE`: the inline visual tools and their guide.
pub const VISUAL_TOOL_NAMES_WITH_GUIDE: [&str; 4] =
    [RENDER_ARTIFACT_TOOL_NAME, RENDER_UI_TOOL_NAME, PREVIEW_VISUAL_TOOL_NAME, VISUALIZE_GUIDE_TOOL_NAME];
/// `GENERATIVE_UI_ESCAPE_MESSAGE`.
pub const GENERATIVE_UI_ESCAPE_MESSAGE: &str = "aiden:generative-ui:escape";

/// `GENERATIVE_UI_IFRAME_SANDBOX`.
pub const GENERATIVE_UI_IFRAME_SANDBOX: &str = "allow-scripts";

/// `GENERATIVE_UI_GUEST_CSP`.
pub const GENERATIVE_UI_GUEST_CSP: &str = "default-src 'none'; script-src 'unsafe-inline' aiden-genui://chart.js aiden-genui://plotly.js aiden-genui://katex.js; style-src 'unsafe-inline' aiden-genui://katex.css aiden-genui://aiden-ui.css; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; worker-src 'none'; media-src data:; webrtc 'block'";

/// `GENERATIVE_UI_DRAFT_THROTTLE_MS`.
pub const GENERATIVE_UI_DRAFT_THROTTLE_MS: u64 = 250;

/// `generativeUiDraftCsp`.
pub fn generative_ui_draft_csp(nonce: &str) -> String {
    GENERATIVE_UI_GUEST_CSP.replacen("script-src 'unsafe-inline'", &format!("script-src 'nonce-{nonce}'"), 1)
}

/// `GENERATIVE_UI_EXPORT_CSP`.
pub const GENERATIVE_UI_EXPORT_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; worker-src 'none'; media-src data:; webrtc 'block'";

/// `GENERATIVE_UI_EXPORT_HOST_CSP`.
pub const GENERATIVE_UI_EXPORT_HOST_CSP: &str = GENERATIVE_UI_EXPORT_CSP;

/// `GENERATIVE_UI_PARENT_FRAME_SRC`.
pub const GENERATIVE_UI_PARENT_FRAME_SRC: &str = "'self' aiden-genui:";

/// `GENERATIVE_UI_PROTOCOL_SCHEME`.
pub const GENERATIVE_UI_PROTOCOL_SCHEME: &str = "aiden-genui";
/// `GENERATIVE_UI_PREVIEW_HOST`.
pub const GENERATIVE_UI_PREVIEW_HOST: &str = "preview";

/// `GENERATIVE_UI_VENDORED_LIBS`.
pub const GENERATIVE_UI_VENDORED_LIBS: [&str; 4] = ["chart.js", "plotly.js", "katex.js", "katex.css"];
/// `GENERATIVE_UI_KIT_LIB`.
pub const GENERATIVE_UI_KIT_LIB: &str = "aiden-ui.css";
/// `GENERATIVE_UI_HOST_LIBS`.
pub const GENERATIVE_UI_HOST_LIBS: [&str; 5] = ["chart.js", "plotly.js", "katex.js", "katex.css", "aiden-ui.css"];

/// `GENERATIVE_UI_UNSUPPORTED_DEVICE_COPY`.
pub const GENERATIVE_UI_UNSUPPORTED_DEVICE_COPY: &str = "Can't view on this device. View in Aiden Agent.";

/// `isHtmlArtifactTitle`.
pub fn is_html_artifact_title(value: &str) -> bool {
    let utf16_len = value.encode_utf16().count();
    if utf16_len == 0 || utf16_len > MAX_HTML_ARTIFACT_TITLE_CHARS {
        return false;
    }
    if aiden_shared::js::trim(value) != value {
        return false;
    }
    for unit in value.encode_utf16() {
        if unit <= 0x1f || unit == 0x7f {
            return false;
        }
    }
    true
}

/// `isHtmlArtifactMediaId`.
pub fn is_html_artifact_media_id(value: &str) -> bool {
    if value.is_empty() || value.len() > 256 {
        return false;
    }
    value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// `generativeUiHostLibraryNameFromUrl`.
pub fn generative_ui_host_library_name_from_url(url_string: &str) -> Option<&'static str> {
    let url = Url::parse(url_string).ok()?;
    if url.scheme() != GENERATIVE_UI_PROTOCOL_SCHEME {
        return None;
    }
    let path = url.path();
    if !path.is_empty() && path != "/" {
        return None;
    }
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    let raw_name = url.host_str().unwrap_or_else(|| path.strip_prefix('/').unwrap_or(path));
    let decoded = percent_decode_utf8(raw_name)?;
    GENERATIVE_UI_HOST_LIBS.iter().copied().find(|item| *item == decoded)
}

/// `generativeUiPreviewTokenFromUrl`.
pub fn generative_ui_preview_token_from_url(url_string: &str) -> Option<String> {
    let url = Url::parse(url_string).ok()?;
    if url.scheme() != GENERATIVE_UI_PROTOCOL_SCHEME {
        return None;
    }
    if url.host_str() != Some(GENERATIVE_UI_PREVIEW_HOST) {
        return None;
    }
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    let token = url.path().strip_prefix('/').unwrap_or(url.path());
    if token.contains('/') {
        return None;
    }
    if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(token.to_ascii_lowercase())
    } else {
        None
    }
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
