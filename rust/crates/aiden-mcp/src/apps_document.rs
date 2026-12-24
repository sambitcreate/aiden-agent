//! One-time `aiden-genui://mcp-app/<token>` document registry (`main/services/mcp-apps-document.ts`).
//!
//! Each app document is registered with its sanitized CSP and served at most once within 60 s.

use std::sync::{Mutex, OnceLock};

use aiden_shared::mcp_apps::{
    MCP_APP_PERMISSIONS_POLICY, McpAppCsp, mcp_app_content_security_policy, mcp_app_document_token_from_url,
    mcp_app_document_url,
};
use indexmap::IndexMap;

const DOCUMENT_TTL_MS: u64 = 60_000;
const MAX_PENDING_DOCUMENTS: usize = 32;

/// One-time app document ready to serve inside the isolated guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMcpAppDocument {
    /// Raw app HTML.
    pub html: String,
    /// Structured sanitized CSP.
    pub csp: McpAppCsp,
    /// Formatted `Content-Security-Policy` header string.
    pub csp_header: String,
    /// Formatted `Permissions-Policy` header string.
    pub permissions_policy: &'static str,
}

struct Entry {
    doc: PendingMcpAppDocument,
    expires_at: u64,
}

fn store() -> &'static Mutex<IndexMap<String, Entry>> {
    static STORE: OnceLock<Mutex<IndexMap<String, Entry>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(IndexMap::new()))
}

fn now_ms() -> u64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()).max(0) as u64
}

fn random_token_64_hex() -> String {
    let a = uuid::Uuid::new_v4().as_bytes().to_owned();
    let b = uuid::Uuid::new_v4().as_bytes().to_owned();
    let mut out = String::with_capacity(64);
    for byte in a.into_iter().chain(b) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn prune(map: &mut IndexMap<String, Entry>, now: u64) {
    map.retain(|_, e| e.expires_at > now);
}

/// Register an app document for one load and return its `aiden-genui://mcp-app/<token>` URL
/// (`registerMcpAppDocument`).
pub fn register_mcp_app_document(html: String, csp: McpAppCsp) -> String {
    register_mcp_app_document_at(html, csp, now_ms())
}

/// Deterministic-clock variant of [`register_mcp_app_document`].
pub fn register_mcp_app_document_at(html: String, csp: McpAppCsp, now: u64) -> String {
    let mut map = store().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    prune(&mut map, now);
    while map.len() >= MAX_PENDING_DOCUMENTS {
        map.shift_remove_index(0);
    }
    let token = random_token_64_hex();
    let csp_header = mcp_app_content_security_policy(&csp);
    map.insert(
        token.clone(),
        Entry {
            doc: PendingMcpAppDocument { html, csp, csp_header, permissions_policy: MCP_APP_PERMISSIONS_POLICY },
            expires_at: now.saturating_add(DOCUMENT_TTL_MS),
        },
    );
    mcp_app_document_url(&token)
}

/// Take the registered app document for `url` once (`mcpAppDocumentResponse`).
pub fn take_mcp_app_document(url: &str) -> Option<PendingMcpAppDocument> {
    take_mcp_app_document_at(url, now_ms())
}

/// Deterministic-clock variant of [`take_mcp_app_document`].
pub fn take_mcp_app_document_at(url: &str, now: u64) -> Option<PendingMcpAppDocument> {
    let token = mcp_app_document_token_from_url(url)?;
    let mut map = store().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    prune(&mut map, now);
    map.shift_remove(&token).map(|e| e.doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_url_is_single_use_and_carries_strict_csp_and_permissions_policy() {
        let url = register_mcp_app_document_at(
            "<html><body>hello</body></html>".to_owned(),
            McpAppCsp { connect_domains: vec!["https://api.example.org".to_owned()], resource_domains: vec![] },
            1_000,
        );
        let doc = take_mcp_app_document_at(&url, 1_500).expect("first take succeeds");
        assert!(doc.csp_header.contains("connect-src https://api.example.org"));
        assert!(doc.permissions_policy.contains("camera=()"));
        assert!(take_mcp_app_document_at(&url, 1_500).is_none(), "second take must fail");
    }
}
