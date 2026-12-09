//! port-of: main/services/generative-ui-preview-store.test.ts

use aiden_genui_core::generative_ui::generative_ui_preview_token_from_url;
use aiden_genui_core::preview_store::GenerativeUiPreviewStore;

fn token_of(src: &str) -> String {
    generative_ui_preview_token_from_url(src).expect("valid preview token")
}

/// ts: a draft stream is served once, progressively, under a nonce-only script policy
#[test]
fn a_draft_stream_is_served_once_progressively_under_a_nonce_only_script_policy() {
    let mut store = GenerativeUiPreviewStore::new();
    let draft = store.open_draft_stream("Revenue", None, 1000).expect("draft stream");
    let token = token_of(&draft.src);
    let response = store.response(&token, 1000).expect("first response");
    assert_eq!(response.status, 200);
    let csp = response.header("content-security-policy").unwrap_or("");
    let prefix = "script-src 'nonce-";
    let start = csp.find(prefix).expect("nonce in csp") + prefix.len();
    let end = start + csp[start..].find('\'').expect("closing quote");
    let nonce = &csp[start..end];
    assert!(nonce.len() >= 16);
    let script_directive = csp.split(';').find(|d| d.trim().starts_with("script-src")).unwrap_or("");
    assert!(!script_directive.contains("unsafe-inline"));
    assert!(csp.contains("connect-src 'none'"));

    draft.append("<p>one</p>");
    draft.append("<script>window.ran=1</script>");
    draft.close();
    let body = response.text();
    assert!(body.contains(&format!(r#"<script nonce="{nonce}">"#)));
    assert!(body.contains("<p>one</p><script>window.ran=1</script>"));
    assert!(store.response(&token, 1000).is_none());
}

/// ts: chunks appended after close are ignored
#[test]
fn chunks_appended_after_close_are_ignored() {
    let mut store = GenerativeUiPreviewStore::new();
    let draft = store.open_draft_stream("T", None, 1000).expect("draft");
    let response = store.response(&token_of(&draft.src), 1000).expect("response");
    draft.append("<p>a</p>");
    draft.close();
    draft.append("<p>late</p>");
    let body = response.text();
    assert!(body.contains("<p>a</p>"));
    assert!(!body.contains("late"));
}

/// ts: static previews keep serving their document until they expire
#[test]
fn static_previews_keep_serving_their_document_until_they_expire() {
    let mut store = GenerativeUiPreviewStore::new();
    let src = store.register_document("<!DOCTYPE html><p>static</p>", 1000);
    let token = token_of(&src);
    let first = store.response(&token, 1000).expect("first");
    let second = store.response(&token, 1000).expect("second");
    assert!(first.text().contains("static"));
    assert!(second.text().contains("static"));
    assert!(first.header("content-security-policy").unwrap_or("").contains("script-src 'unsafe-inline'"));
    assert!(store.response(&"c".repeat(64), 1000).is_none());
}
