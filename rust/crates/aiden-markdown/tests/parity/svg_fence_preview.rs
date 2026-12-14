//! port-of: renderer/lib/svg-fence-preview.test.ts
//!
//! Runs against the fence preview the chat actually draws (`aiden_markdown::code_block`). The TS
//! helper returns a `data:image/svg+xml` URL for an `<img>`; Rune's rasterizer takes the SVG
//! source itself, so `decode` here is the identity and every case asserts the same source.

use aiden_markdown::code_block::{SVG_PREVIEW_MAX_BYTES, svg_preview_source};

const CIRCLE: &str =
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/></svg>"#;

/// The preview source as drawn (the TS test decodes its data URL back to this source).
fn decode(source: &str) -> String {
    source.to_owned()
}

/// ts: a complete svg fence becomes a data URL that decodes to the trimmed source
#[test]
fn a_complete_svg_fence_becomes_a_data_url_that_decodes_to_the_trimmed_source() {
    let url = svg_preview_source(&format!("\n  {CIRCLE}\n\n"), Some("svg")).unwrap();
    assert_eq!(decode(&url), CIRCLE);
}

/// ts: the language must be svg in any case
#[test]
fn the_language_must_be_svg_in_any_case() {
    assert!(svg_preview_source(CIRCLE, Some("SVG")).is_some());
    assert!(svg_preview_source(CIRCLE, Some("xml")).is_none());
    assert!(svg_preview_source(CIRCLE, Some("html")).is_none());
    assert!(svg_preview_source(CIRCLE, None).is_none());
}

/// ts: an xml prolog and leading comments are allowed before the svg element
#[test]
fn an_xml_prolog_and_leading_comments_are_allowed_before_the_svg_element() {
    let source = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- drawn by the agent -->\n{CIRCLE}");
    let url = svg_preview_source(&source, Some("svg")).unwrap();
    assert_eq!(decode(&url), source);
}

/// ts: an Inkscape or Illustrator doctype is allowed before the svg element
#[test]
fn an_inkscape_or_illustrator_doctype_is_allowed_before_the_svg_element() {
    let inkscape = [
        r#"<?xml version="1.0" encoding="UTF-8" standalone="no"?>"#,
        "<!-- Created with Inkscape (http://www.inkscape.org/) -->",
        "",
        r#"<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN""#,
        r#"  "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">"#,
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape""#,
        r#"   width="210mm" height="297mm" viewBox="0 0 210 297" version="1.1" id="svg8">"#,
        r#"  <g inkscape:label="Layer 1" inkscape:groupmode="layer" id="layer1">"#,
        r#"    <circle style="fill:#000000" cx="105" cy="148" r="40" id="path10" />"#,
        "  </g>",
        "</svg>",
    ]
    .join("\n");
    assert_eq!(decode(&svg_preview_source(&inkscape, Some("svg")).unwrap()), inkscape);

    let illustrator = [
        r#"<?xml version="1.0" encoding="utf-8"?>"#,
        "<!-- Generator: Adobe Illustrator 27.0.0, SVG Export Plug-In . SVG Version: 6.00 Build 0)  -->",
        r#"<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd" ["#,
        "\t<!ENTITY ns_flows \"http://ns.adobe.com/Flows/1.0/\">",
        "\t<!ENTITY note \"a]b>c\">",
        "]>",
        r#"<svg version="1.1" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/></svg>"#,
    ]
    .join("\n");
    let drawn = decode(&svg_preview_source(&illustrator, Some("svg")).unwrap());
    assert!(drawn.ends_with(r#"<svg xmlns="http://www.w3.org/2000/svg" version="1.1" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/></svg>"#));

    assert!(svg_preview_source(&format!("<!DOCTYPE svg>\n<!DOCTYPE svg>\n{CIRCLE}"), Some("svg")).is_none());
    assert!(svg_preview_source("<!DOCTYPE svg [ <!ENTITY a \"b\">", Some("svg")).is_none());
}

/// ts: a fence that is not one whole svg element has no preview
#[test]
fn a_fence_that_is_not_one_whole_svg_element_has_no_preview() {
    assert!(svg_preview_source(r#"<svg viewBox="0 0 10 10"><circle r="4"/>"#, Some("svg")).is_none());
    assert!(svg_preview_source("<div><svg></svg></div>", Some("svg")).is_none());
    assert!(svg_preview_source("<svgfoo></svg>", Some("svg")).is_none());
    assert!(svg_preview_source("", Some("svg")).is_none());
}

/// ts: a source over the UTF-8 cap has no preview, one at the cap does
#[test]
fn a_source_over_the_utf8_cap_has_no_preview_one_at_the_cap_does() {
    let open = r#"<svg xmlns="http://www.w3.org/2000/svg"><path d=""#;
    let close = r#""/></svg>"#;
    let fill = |bytes: usize, ch: &str, ch_bytes: usize| ch.repeat((bytes - open.len() - close.len()) / ch_bytes);
    let at_cap = format!("{open}{}{close}", fill(SVG_PREVIEW_MAX_BYTES, "M", 1));
    assert_eq!(at_cap.len(), SVG_PREVIEW_MAX_BYTES);
    assert!(svg_preview_source(&at_cap, Some("svg")).is_some());
    assert!(svg_preview_source(&format!("{open}M{}", &at_cap[open.len()..]), Some("svg")).is_none());
    let multibyte = format!("{open}{}{close}", fill(SVG_PREVIEW_MAX_BYTES + 3, "é", 2));
    assert!(multibyte.chars().count() < SVG_PREVIEW_MAX_BYTES);
    assert!(svg_preview_source(&multibyte, Some("svg")).is_none());
    assert!(svg_preview_source(&format!("{at_cap}\n"), Some("svg")).is_none());
}

/// ts: a root without a namespace gets the SVG namespace so the browser can draw it
#[test]
fn a_root_without_a_namespace_gets_the_svg_namespace_so_the_browser_can_draw_it() {
    let bare = r#"<svg viewBox="0 0 10 10" data-note="xmlns=nope"><circle r="4"/></svg>"#;
    assert_eq!(
        decode(&svg_preview_source(bare, Some("svg")).unwrap()),
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" data-note="xmlns=nope"><circle r="4"/></svg>"#,
    );
    let prolog = "<?xml version=\"1.0\"?>\n<!-- <svg> -->\n<svg\n  width=\"4\"><path d=\"M0 0\"/></svg>";
    assert_eq!(
        decode(&svg_preview_source(prolog, Some("svg")).unwrap()),
        "<?xml version=\"1.0\"?>\n<!-- <svg> -->\n<svg xmlns=\"http://www.w3.org/2000/svg\"\n  width=\"4\"><path d=\"M0 0\"/></svg>",
    );
    let xlink_only = r##"<svg xmlns:xlink="http://www.w3.org/1999/xlink"><use xlink:href="#a"/></svg>"##;
    assert!(
        decode(&svg_preview_source(xlink_only, Some("svg")).unwrap())
            .starts_with(r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="#)
    );
}

/// ts: a root that already names a default namespace is left as written
#[test]
fn a_root_that_already_names_a_default_namespace_is_left_as_written() {
    for source in [CIRCLE, "<svg xmlns='http://www.w3.org/2000/svg'><g/></svg>", r#"<svg xmlns=""><g/></svg>"#] {
        assert_eq!(decode(&svg_preview_source(source, Some("svg")).unwrap()), source);
    }
}
