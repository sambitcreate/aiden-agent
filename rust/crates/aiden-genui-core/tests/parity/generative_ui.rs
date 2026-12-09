//! port-of: renderer/shared/generative-ui.test.ts

use aiden_genui_core::generative_ui::{
    GENERATIVE_UI_UNSUPPORTED_DEVICE_COPY, RENDER_ARTIFACT_TOOL_NAME, generative_ui_host_library_name_from_url,
    generative_ui_preview_token_from_url, is_html_artifact_media_id, is_html_artifact_title,
};

/// ts: HTML artifact titles reject controls, padding, and empty values
#[test]
fn html_artifact_titles_reject_controls_padding_and_empty_values() {
    assert!(is_html_artifact_title("Dependencies"));
    assert!(!is_html_artifact_title(""));
    assert!(!is_html_artifact_title(" leading"));
    assert!(!is_html_artifact_title("trailing "));
    assert!(!is_html_artifact_title("bad\ntitle"));
    assert!(!is_html_artifact_title(&"a".repeat(121)));
    assert!(is_html_artifact_title(&"a".repeat(120)));
}

/// ts: HTML artifact media ids are opaque identities, not paths
#[test]
fn html_artifact_media_ids_are_opaque_identities_not_paths() {
    assert!(is_html_artifact_media_id("chat-1:gen-1:call-1"));
    assert!(!is_html_artifact_media_id("../etc/passwd"));
    assert!(!is_html_artifact_media_id("media id"));
    assert!(!is_html_artifact_media_id(""));
}

/// ts: render_artifact tool name is the host-owned constant
#[test]
fn render_artifact_tool_name_is_the_host_owned_constant() {
    assert_eq!(RENDER_ARTIFACT_TOOL_NAME, "render_artifact");
}

/// ts: mobile fallback copy is fixed host-owned text
#[test]
fn mobile_fallback_copy_is_fixed_host_owned_text() {
    assert_eq!(GENERATIVE_UI_UNSUPPORTED_DEVICE_COPY, "Can't view on this device. View in Aiden Agent.");
}

/// ts: aiden-genui URLs only resolve exact host library names
#[test]
fn aiden_genui_urls_only_resolve_exact_host_library_names() {
    assert_eq!(generative_ui_host_library_name_from_url("aiden-genui://chart.js"), Some("chart.js"));
    assert_eq!(generative_ui_host_library_name_from_url("aiden-genui://../chart.js"), None);
    assert_eq!(generative_ui_host_library_name_from_url("aiden-genui://chart.js/extra"), None);
    assert_eq!(generative_ui_host_library_name_from_url("aiden-genui://chart.js?x=1"), None);
}

/// ts: preview documents require an exact 64-hex token path
#[test]
fn preview_documents_require_an_exact_64_hex_token_path() {
    let token = "a".repeat(64);
    assert_eq!(generative_ui_preview_token_from_url(&format!("aiden-genui://preview/{token}")), Some(token.clone()));
    assert_eq!(
        generative_ui_preview_token_from_url(&format!("aiden-genui://preview/{}", token.to_uppercase())),
        Some(token.clone())
    );
    assert_eq!(generative_ui_preview_token_from_url(&format!("aiden-genui://preview/{token}/extra")), None);
    assert_eq!(generative_ui_preview_token_from_url(&format!("aiden-genui://preview/{token}?steal=1")), None);
    assert_eq!(generative_ui_preview_token_from_url(&format!("aiden-genui://preview/{token}#frag")), None);
    assert_eq!(generative_ui_preview_token_from_url("aiden-genui://preview/not-hex"), None);
    assert_eq!(generative_ui_preview_token_from_url("aiden-genui://chart.js"), None);
}
