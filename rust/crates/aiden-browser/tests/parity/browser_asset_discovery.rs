//! port-of: main/services/browser/asset-discovery.test.ts

use std::collections::BTreeSet;

use aiden_browser::asset_discovery::{
    BROWSER_DISCOVERY_LIMITS_REFERENCES, BrowserAssetSourceKind, browser_asset_references,
};

fn set(urls: &[String]) -> BTreeSet<&str> {
    urls.iter().map(String::as_str).collect()
}

/// ts: HTML parsing follows actual static resources and decodes attributes without granting document links
#[test]
fn html_parsing_follows_actual_static_resources_and_decodes_attributes_without_granting_document_links() {
    let result = browser_asset_references(
        r#"<!doctype html><base href="./assets/">
    <!-- <script src="comment.js"></script> -->
    <link href="theme.css?x=1&amp;y=2" rel="stylesheet"><link href="app.mjs" rel="modulepreload">
    <script src="app.js"></script><img src="one.png" srcset="two.png 2x, data:image/png;base64,AAAA 1x, three.png 3x">
    <source srcset="four.webp 1x"><video poster="poster.png"></video>
    <a href="private.html">Other</a><iframe src="private.html"></iframe><object data="private.pdf"></object>
    <template><img src="inert.png"></template><script>const text='<img src="fake.png">';fetch('private.svg');</script>
    <style>@import "inline.css";body{background:url('background.png')}</style>
    <div style="background:url('inline.png')"></div><script type="module">import './inline.mjs';</script>"#,
        BrowserAssetSourceKind::Html,
    );
    assert_eq!(result.base_href.as_deref(), Some("./assets/"));
    assert_eq!(
        result.urls,
        vec![
            "theme.css?x=1&y=2",
            "app.mjs",
            "app.js",
            "one.png",
            "two.png",
            "data:image/png;base64,AAAA",
            "three.png",
            "four.webp",
            "poster.png",
            "background.png",
            "inline.css",
            "inline.png",
            "./inline.mjs",
        ]
    );
    assert!(!result.incomplete);
}

/// ts: CSS tokens support imports, escaped URLs, fonts and image sets but ignore ordinary strings
#[test]
fn css_tokens_support_imports_escaped_urls_fonts_and_image_sets_but_ignore_ordinary_strings() {
    let result = browser_asset_references(
        r#"/*url(comment.png)*/ @import url("nested.css") layer(theme);@import 'print.css' print;
    @font-face{src:url(font.woff2) format('woff2')}body{background:image-set('one.png' 1x,url(two.png) 2x);content:'url(fake.png)';--icon:url(icon\20 name.svg)}"#,
        BrowserAssetSourceKind::Css,
    );
    assert_eq!(
        set(&result.urls),
        BTreeSet::from(["nested.css", "print.css", "font.woff2", "one.png", "two.png", "icon name.svg"])
    );
    assert!(!result.incomplete);
}

/// ts: module parser discovers literal imports and reexports without executing source or inferring dynamic paths
#[test]
fn module_parser_discovers_literal_imports_and_reexports_without_executing_source_or_inferring_dynamic_paths() {
    let result = browser_asset_references(
        r#"import './one.js';import {x} from './two.js';export {x} from '/root.js';export * from './three.js';
    async function load(){ await import('./chunk.js');await import('./' + computed); }
    const string="import './fake.js'"; fetch('./private.svg');import 'package';"#,
        BrowserAssetSourceKind::Module,
    );
    assert_eq!(set(&result.urls), BTreeSet::from(["./one.js", "./two.js", "/root.js", "./three.js", "./chunk.js"]));
    assert!(!result.incomplete);
}

/// ts: parse failures and reference overflow remain explicit and bounded
#[test]
fn parse_failures_and_reference_overflow_remain_explicit_and_bounded() {
    assert!(browser_asset_references("import {", BrowserAssetSourceKind::Module).incomplete);
    assert!(browser_asset_references("a{", BrowserAssetSourceKind::Css).incomplete);
    let html: String = (0..600).map(|index| format!("<img src=\"{index}.png\">")).collect();
    let result = browser_asset_references(&html, BrowserAssetSourceKind::Html);
    assert_eq!(result.urls.len(), BROWSER_DISCOVERY_LIMITS_REFERENCES);
    assert!(result.incomplete);
}
