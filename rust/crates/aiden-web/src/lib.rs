//! Public-only resolver, fetch transport, page text, transcript image fetch and the web search
//! core with the default Exa route (master plan D6, D7, D21).
//!
//! - [`transport`]: `web-fetch-transport.ts` (5 MiB, 20 s, 5 redirects, per-hop public check).
//! - [`public_only`]: `public-only-fetch.ts` (watch checks; connects only to checked addresses).
//! - [`page_text`]: `web-page-text.ts` (HTML to lines; read mode only).
//! - [`image`]: `transcript-image-fetch.ts` plus the raster validation it needs.
//! - [`search`]: `web-search-core.ts`, `web-search-exa-core.ts`, the adapter kit, the provider
//!   registry's settings model, and the route runner (Exa only in v0.1; other providers answer
//!   "provider unavailable").
#![forbid(unsafe_code)]

pub mod address;
pub mod bounded;
pub mod charset;
pub mod extract_keys;
pub mod extract_model;
pub mod html;
pub mod image;
pub mod page_text;
pub mod public_only;
pub mod search;
pub mod transport;
pub mod web_search_credentials;

pub use address::{is_private_ip_address, is_public_address};

/// JavaScript's `String.prototype.trim` whitespace set.
pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

/// `String.prototype.trim`.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}
