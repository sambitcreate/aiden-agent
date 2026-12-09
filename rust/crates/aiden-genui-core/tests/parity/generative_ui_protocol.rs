//! port-of: main/services/generative-ui-protocol.test.ts

use aiden_genui_core::generative_ui::{generative_ui_host_library_name_from_url, generative_ui_preview_token_from_url};

/// ts: custom protocol only serves the exact host library names
#[test]
fn custom_protocol_only_serves_the_exact_host_library_names() {
    assert_eq!(generative_ui_host_library_name_from_url("aiden-genui://chart.js"), Some("chart.js"));
    assert_eq!(generative_ui_host_library_name_from_url("aiden-genui://katex.css"), Some("katex.css"));
    assert_eq!(generative_ui_host_library_name_from_url("aiden-genui://chart.js.evil"), None);
    assert_eq!(generative_ui_host_library_name_from_url("https://chart.js"), None);
    assert_eq!(generative_ui_host_library_name_from_url("aiden-genui://../chart.js"), None);
    assert_eq!(generative_ui_host_library_name_from_url("aiden-genui://chart.js/extra"), None);
    assert_eq!(generative_ui_host_library_name_from_url("aiden-genui://chart.js?x=1"), None);
    assert_eq!(generative_ui_host_library_name_from_url("not a url"), None);
}

/// ts: preview URLs reject extra path, query, and fragment
#[test]
fn preview_urls_reject_extra_path_query_and_fragment() {
    let token = "b".repeat(64);
    assert_eq!(generative_ui_preview_token_from_url(&format!("aiden-genui://preview/{token}")), Some(token.clone()));
    assert_eq!(generative_ui_preview_token_from_url(&format!("aiden-genui://preview/{token}/x")), None);
    assert_eq!(generative_ui_preview_token_from_url(&format!("aiden-genui://preview/{token}?q=1")), None);
}
