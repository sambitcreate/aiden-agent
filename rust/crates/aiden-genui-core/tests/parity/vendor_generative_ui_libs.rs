//! port-of: scripts/vendor-generative-ui-libs.test.mjs

use std::path::Path;

use aiden_genui_core::vendor::{
    GENERATIVE_UI_VENDOR_SOURCES, inline_katex_fonts, keep_woff2_font_sources, vendor_destination_directory,
    vendor_katex_css, vendor_source_path,
};
use base64::Engine as _;

/// ts: vendor sources stay inside node_modules and write into resources/generative-ui
#[test]
fn vendor_sources_stay_inside_node_modules_and_write_into_resources_generative_ui() {
    let root = Path::new("/repo");
    let chart = GENERATIVE_UI_VENDOR_SOURCES.iter().find(|(k, _)| *k == "chart.umd.min.js").expect("chart").1;
    assert_eq!(vendor_source_path(root, chart), Path::new("/repo/node_modules/chart.js/dist/chart.umd.min.js"));
    assert_eq!(vendor_destination_directory(root), Path::new("/repo/resources/generative-ui"));
    for (_, segments) in GENERATIVE_UI_VENDOR_SOURCES {
        let source = vendor_source_path(root, segments);
        assert!(source.starts_with(root.join("node_modules")));
        let ext = source.extension().and_then(|s| s.to_str());
        assert!(ext == Some("js") || ext == Some("css"));
    }
}

/// ts: KaTeX CSS font URLs are rewritten to data URIs with an allowlisted basename
#[test]
fn katex_css_font_urls_are_rewritten_to_data_uris_with_an_allowlisted_basename() {
    let css = inline_katex_fonts(
        r#"@font-face{src:url(fonts/KaTeX_Main-Regular.woff2) format("woff2")}"#,
        Path::new("/tmp/fonts"),
    )
    .expect("inlined");
    assert!(css.contains("data:font/woff2;base64,{{KaTeX_Main-Regular.woff2}}"));
    let err =
        inline_katex_fonts("src:url(fonts/../evil.woff2)", Path::new("/tmp/fonts")).expect_err("reject traversal");
    assert!(err.contains("Unexpected KaTeX font URL"), "{err}");
}

/// ts: the vendored KaTeX stylesheet inlines only each face's woff2 font
#[test]
fn the_vendored_katex_stylesheet_inlines_only_each_faces_woff2_font() {
    let dir = tempfile::tempdir().expect("tempdir");
    for (name, bytes) in [
        ("KaTeX_Main-Regular.woff2", "main-woff2"),
        ("KaTeX_Main-Regular.woff", "main-woff"),
        ("KaTeX_Main-Regular.ttf", "main-ttf"),
        ("KaTeX_Math-Italic.woff2", "math-woff2"),
        ("KaTeX_Math-Italic.woff", "math-woff"),
        ("KaTeX_Math-Italic.ttf", "math-ttf"),
    ] {
        std::fs::write(dir.path().join(name), bytes).expect("write font");
    }
    let input = concat!(
        r#"@font-face{font-family:KaTeX_Main;src:url(fonts/KaTeX_Main-Regular.woff2) format("woff2"),url(fonts/KaTeX_Main-Regular.woff) format("woff"),url(fonts/KaTeX_Main-Regular.ttf) format("truetype")}"#,
        r#".katex{font:normal 1.21em KaTeX_Main}"#,
        r#"@font-face{font-family:KaTeX_Math;font-style:italic;src:url(fonts/KaTeX_Math-Italic.ttf) format("truetype"),url(fonts/KaTeX_Math-Italic.woff2) format("woff2");font-display:block}"#,
    );
    let css = vendor_katex_css(input, dir.path()).expect("vendored");
    let main_b64 = base64::engine::general_purpose::STANDARD.encode("main-woff2");
    let math_b64 = base64::engine::general_purpose::STANDARD.encode("math-woff2");
    assert!(css.contains(&format!(r#"url("data:font/woff2;base64,{main_b64}")"#)));
    assert!(css.contains(&format!(r#"url("data:font/woff2;base64,{math_b64}")"#)));
    assert!(!css.contains("truetype"));
    assert!(!css.contains(r#"format("woff")"#));
    assert!(css.contains(".katex{font:normal 1.21em KaTeX_Main}"));
    assert!(css.ends_with("font-display:block}"));
}

/// ts: a KaTeX font face without a woff2 source fails the vendor step
#[test]
fn a_katex_font_face_without_a_woff2_source_fails_the_vendor_step() {
    let err = keep_woff2_font_sources(
        r#"@font-face{font-family:KaTeX_Size1;src:url(fonts/KaTeX_Size1-Regular.woff) format("woff"),url(fonts/KaTeX_Size1-Regular.ttf) format("truetype")}"#,
    )
    .expect_err("should fail");
    assert!(err.contains("no woff2 source"), "{err}");
}
