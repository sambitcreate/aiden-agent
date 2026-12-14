//! port-of: main/services/visual-viewer-document.test.ts

use std::collections::BTreeMap;

use aiden_browser::ui_state::{
    MAX_VISUAL_VIEWER_DOCUMENT_BYTES, VISUAL_VIEWER_CSP, VISUAL_VIEWER_PAYLOAD_ELEMENT_ID, VisualViewerAppearance,
    VisualViewerBundle, VisualViewerSource, build_visual_viewer_document, parse_visual_viewer_query,
    visual_viewer_document_etag,
};
use serde_json::json;

const BUNDLE: VisualViewerBundle<'static> =
    VisualViewerBundle { script: "window.__viewer = true;", style: "main{color:red}" };

fn libraries() -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    m.insert("chart.js".to_owned(), "/* CHART-SOURCE */ window.Chart = function () {};".to_owned());
    m.insert("plotly.js".to_owned(), "/* PLOTLY-SOURCE */ window.Plotly = {};".to_owned());
    m.insert("katex.js".to_owned(), "/* KATEX-SOURCE */".to_owned());
    m.insert("katex.css".to_owned(), "/* KATEX-STYLE */".to_owned());
    m
}

fn light() -> VisualViewerAppearance {
    VisualViewerAppearance { scheme: "light".to_owned(), preset: "aiden".to_owned() }
}

fn ui_visual() -> serde_json::Value {
    json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-1",
        "title": "Plan options",
        "catalogVersion": 1,
        "tree": { "t": "Visual", "k": "0", "c": [{ "t": "#text", "k": "0.0", "s": "Team" }] },
        "fallbackText": "Plan options: Team",
    })
}

fn payload_of(document: &str) -> serde_json::Value {
    let marker = format!(r#"<script type="application/json" id="{VISUAL_VIEWER_PAYLOAD_ELEMENT_ID}">"#);
    let start = document.find(&marker).expect("payload element present") + marker.len();
    let end = document[start..].find("</script>").expect("closing payload tag") + start;
    serde_json::from_str(&document[start..end]).expect("valid json payload")
}

fn parse_qs(raw: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(raw.as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect()
}

/// ts: viewer query defaults to the light Aiden theme and falls back for presets this host does not know
#[test]
fn viewer_query_defaults_to_the_light_aiden_theme_and_falls_back_for_presets_this_host_does_not_know() {
    assert_eq!(parse_visual_viewer_query(&parse_qs("")).unwrap(), light());
    assert_eq!(
        parse_visual_viewer_query(&parse_qs("scheme=dark&theme=midnight")).unwrap(),
        VisualViewerAppearance { scheme: "dark".to_owned(), preset: "midnight".to_owned() }
    );
    assert_eq!(parse_visual_viewer_query(&parse_qs("theme=aurora-2")).unwrap(), light());
    for bad in ["scheme=sepia", "theme=Mid night", "theme=%3Cx%3E", "scheme=dark&scheme=light", "theme=aiden&extra=1"] {
        assert!(parse_visual_viewer_query(&parse_qs(bad)).is_err(), "bad={bad}");
    }
}

/// ts: an HTML visual travels as a sandboxed guest that cannot break out of the payload
#[test]
fn an_html_visual_travels_as_a_sandboxed_guest_that_cannot_break_out_of_the_payload() {
    let html = "<div id=\"x\"></div></script><script>alert(1)</script><!-- --> \u{2028} <script>new Chart(document.getElementById(\"x\"), {})</script>";
    let document = build_visual_viewer_document(
        &VisualViewerSource::Html { title: "Totals <b>", html, layout: Some("wide") },
        &VisualViewerAppearance { scheme: "dark".to_owned(), preset: "dusk".to_owned() },
        &BUNDLE,
        &libraries(),
    )
    .unwrap();

    assert_eq!(document.matches("</script>").count(), 2);
    assert!(
        document.contains(&format!(r#"<meta http-equiv="Content-Security-Policy" content="{VISUAL_VIEWER_CSP}">"#))
    );
    assert!(document.contains("<title>Totals &lt;b&gt;</title>"));

    let payload = payload_of(&document);
    assert_eq!(payload["kind"], "html");
    assert_eq!(payload["title"], "Totals <b>");
    assert_eq!(payload["scheme"], "dark");
    assert_eq!(payload["preset"], "dusk");
    assert_eq!(payload["layout"], "wide");
    let guest = payload["guest"].as_str().unwrap();
    assert!(guest.contains(&html[..20]));
    assert!(!guest.contains("aiden-genui://"));
    assert!(guest.contains("CHART-SOURCE"));
    assert!(!guest.contains("PLOTLY-SOURCE"));
    assert!(!guest.contains("KATEX-SOURCE"));
    assert!(guest.contains(".aiden-card"));
}

/// ts: the phone viewer refuses an HTML visual whose rendered body loads something the document hides
#[test]
fn the_phone_viewer_refuses_an_html_visual_whose_rendered_body_loads_something_the_document_hides() {
    let hidden = r#"<!-- <body><iframe src="https://evil.test/"></iframe></body> -->"#;
    let err = build_visual_viewer_document(
        &VisualViewerSource::Html { title: "T", html: hidden, layout: None },
        &light(),
        &BUNDLE,
        &libraries(),
    )
    .unwrap_err();
    assert!(err.contains("iframes"), "err={err}");
}

/// ts: an HTML visual that draws with Plotly or KaTeX gets those libraries
#[test]
fn an_html_visual_that_draws_with_plotly_or_katex_gets_those_libraries() {
    let document = build_visual_viewer_document(
        &VisualViewerSource::Html {
            title: "Fit",
            html: r#"<div id="p"></div><script>Plotly.newPlot("p", []); katex.render("x", p);</script>"#,
            layout: None,
        },
        &light(),
        &BUNDLE,
        &libraries(),
    )
    .unwrap();
    let payload = payload_of(&document);
    let guest = payload["guest"].as_str().unwrap();
    assert!(guest.contains("PLOTLY-SOURCE") && guest.contains("KATEX-SOURCE") && guest.contains("KATEX-STYLE"));
    assert!(!guest.contains("CHART-SOURCE"));
}

/// ts: a native visual carries its tree and only the images handed to it
#[test]
fn a_native_visual_carries_its_tree_and_only_the_images_handed_to_it() {
    let document = build_visual_viewer_document(
        &VisualViewerSource::Ui {
            title: "Plan options",
            visual: ui_visual(),
            attachments: vec![json!({ "id": "photo-1", "mimeType": "image/png", "data": "AAAA", "name": "ignored" })],
            layout: None,
        },
        &light(),
        &BUNDLE,
        &libraries(),
    )
    .unwrap();
    let payload = payload_of(&document);
    assert_eq!(payload["kind"], "ui");
    assert_eq!(payload["visual"], ui_visual());
    assert_eq!(payload["attachments"], json!([{ "id": "photo-1", "mimeType": "image/png", "data": "AAAA" }]));
    assert!(!document.contains("CHART-SOURCE"));
    assert!(document.contains(BUNDLE.script) && document.contains(BUNDLE.style));
}

/// ts: documents refuse a bundle that could end its own element and anything over the size bound
#[test]
fn documents_refuse_a_bundle_that_could_end_its_own_element_and_anything_over_the_size_bound() {
    let source = VisualViewerSource::Ui { title: "Plan", visual: ui_visual(), attachments: vec![], layout: None };
    let err1 = build_visual_viewer_document(
        &source,
        &light(),
        &VisualViewerBundle { script: "x='</script>'", style: BUNDLE.style },
        &libraries(),
    )
    .unwrap_err();
    assert!(err1.contains("cannot be inlined"));
    let err2 = build_visual_viewer_document(
        &source,
        &light(),
        &VisualViewerBundle { script: BUNDLE.script, style: "</style>" },
        &libraries(),
    )
    .unwrap_err();
    assert!(err2.contains("cannot be inlined"));
    let huge = VisualViewerSource::Ui {
        title: "Plan",
        visual: ui_visual(),
        attachments: vec![
            json!({ "id": "big", "mimeType": "image/png", "data": "A".repeat(MAX_VISUAL_VIEWER_DOCUMENT_BYTES) }),
        ],
        layout: None,
    };
    let err3 = build_visual_viewer_document(&huge, &light(), &BUNDLE, &libraries()).unwrap_err();
    assert!(err3.contains("too large"));
}

/// ts: the document ETag changes with the document and only with it
#[test]
fn the_document_etag_changes_with_the_document_and_only_with_it() {
    let source = VisualViewerSource::Ui { title: "Plan", visual: ui_visual(), attachments: vec![], layout: None };
    let first = build_visual_viewer_document(&source, &light(), &BUNDLE, &libraries()).unwrap();
    let again = build_visual_viewer_document(&source, &light(), &BUNDLE, &libraries()).unwrap();
    let dark = build_visual_viewer_document(
        &source,
        &VisualViewerAppearance { scheme: "dark".to_owned(), preset: "aiden".to_owned() },
        &BUNDLE,
        &libraries(),
    )
    .unwrap();
    let etag1 = visual_viewer_document_etag(&first);
    assert_eq!(etag1, visual_viewer_document_etag(&again));
    assert_ne!(etag1, visual_viewer_document_etag(&dark));
    assert_eq!(etag1.len(), 45);
    assert!(etag1.starts_with('"') && etag1.ends_with('"'));
}
