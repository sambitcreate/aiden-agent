//! The `aiden-design` URL shape (`renderer/shared/design-canvas/url.ts`).

use crate::unicode_prefix::encode_uri_component;

/// Scheme name for design canvas URLs.
pub const DESIGN_SCHEME: &str = "aiden-design";

/// `aiden-design://<grant>/<relative-path>` with each path segment percent-encoded.
pub fn design_url(grant: &str, relative_path: &str) -> String {
    let encoded: Vec<String> = relative_path.split('/').map(encode_uri_component).collect();
    format!("{DESIGN_SCHEME}://{grant}/{}", encoded.join("/"))
}
