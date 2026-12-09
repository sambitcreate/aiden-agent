//! port-of: main/services/generative-ui-host-libraries.test.ts

use aiden_genui_core::generative_ui::GENERATIVE_UI_VENDORED_LIBS;
use aiden_genui_core::host_libraries::{generative_ui_library_path, read_generative_ui_host_library};

/// ts: the generated Aiden kit is served as CSS without touching the vendored directory
#[test]
fn the_generated_aiden_kit_is_served_as_css_without_touching_the_vendored_directory() {
    let kit = read_generative_ui_host_library("aiden-ui.css").expect("kit css");
    assert_eq!(kit.mime_type, "text/css; charset=utf-8");
    let css = String::from_utf8(kit.bytes).expect("utf8");
    assert!(css.contains(".aiden-btn"));
}

/// ts: host library names map to allowlisted filenames under resources/generative-ui
#[test]
fn host_library_names_map_to_allowlisted_filenames_under_resources_generative_ui() {
    assert_eq!(GENERATIVE_UI_VENDORED_LIBS.len(), 4);
    assert!(
        generative_ui_library_path("chart.js")
            .and_then(|p| p.to_str().map(str::to_owned))
            .is_some_and(|s| s.ends_with("chart.umd.min.js"))
    );
    assert!(
        generative_ui_library_path("plotly.js")
            .and_then(|p| p.to_str().map(str::to_owned))
            .is_some_and(|s| s.ends_with("plotly.min.js"))
    );
    assert!(
        generative_ui_library_path("katex.js")
            .and_then(|p| p.to_str().map(str::to_owned))
            .is_some_and(|s| s.ends_with("katex.min.js"))
    );
    assert!(
        generative_ui_library_path("katex.css")
            .and_then(|p| p.to_str().map(str::to_owned))
            .is_some_and(|s| s.ends_with("katex.min.css"))
    );
}

/// ts: unknown host library names are not read from disk
#[test]
fn unknown_host_library_names_are_not_read_from_disk() {
    assert_eq!(read_generative_ui_host_library("../chart.js"), None);
    assert_eq!(read_generative_ui_host_library("chart.umd.min.js"), None);
}
