//! port-of: renderer/components/code-block.test.tsx
//!
//! `CodeBlock` is the fence frame of chat Markdown here, so each case renders the fence through
//! [`aiden_markdown::ChatMarkdown`]: `previewable` is chat (not restricted), `plain` is a fence
//! still open in a streamed prefix. The rasterizer is the host's; the fake records sources and
//! fails the ones a case names, as the `<img>` error event does in the browser.

use aiden_markdown::code_block::{SVG_FAILED, svg_preview_source};

use crate::support::{DRAWN, Doc, mount, pressed, texts};

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/></svg>"#;

fn fence(lang: &str, code: &str) -> String {
    format!("```{lang}\n{code}\n```\n")
}

fn shows_code(h: &aiden_rune_test::Harness<Doc>) -> bool {
    texts(h).iter().any(|t| t.contains("<circle"))
}

/// ts: a closed chat svg fence offers an unpressed Preview toggle
#[test]
fn a_closed_chat_svg_fence_offers_an_unpressed_preview_toggle() {
    let h = mount(Doc { source: fence("svg", SVG), ..Doc::default() });
    assert_eq!(pressed(&h, "Preview"), vec![false]);
    assert!(shows_code(&h), "starts on the code");
}

/// ts: no Preview toggle outside chat, while streaming, or for other languages
#[test]
fn no_preview_toggle_outside_chat_while_streaming_or_for_other_languages() {
    let h = mount(Doc { source: fence("svg", SVG), restricted: true, ..Doc::default() });
    assert_eq!(pressed(&h, "Preview"), Vec::<bool>::new());
    let h = mount(Doc { source: format!("```svg\n{SVG}\n"), streaming: true, ..Doc::default() });
    assert_eq!(pressed(&h, "Preview"), Vec::<bool>::new(), "an open fence is plain");
    let h = mount(Doc { source: fence("ts", SVG), ..Doc::default() });
    assert_eq!(pressed(&h, "Preview"), Vec::<bool>::new());
    let h = mount(Doc { source: fence("svg", r#"<svg viewBox="0 0 1 1">"#), ..Doc::default() });
    assert_eq!(pressed(&h, "Preview"), Vec::<bool>::new());
}

/// ts: Preview swaps the code for the drawing and back, keeping Copy
#[test]
fn preview_swaps_the_code_for_the_drawing_and_back_keeping_copy() {
    DRAWN.with_borrow_mut(Vec::clear);
    let mut h = mount(Doc { source: fence("svg", SVG), ..Doc::default() });
    assert!(h.click("md-code-0-preview"));
    assert_eq!(pressed(&h, "Preview"), vec![true]);
    assert!(h.by_role("image", "SVG preview").is_some());
    assert_eq!(DRAWN.with_borrow(|d| d.last().cloned()), Some(SVG.to_owned()), "the drawing is the fence's SVG");
    assert!(!shows_code(&h));
    assert!(h.by_role("button", "Copy code").is_some());

    assert!(h.click("md-code-0-preview"));
    assert_eq!(pressed(&h, "Preview"), vec![false]);
    assert!(h.by_role("image", "SVG preview").is_none());
    assert!(shows_code(&h));
}

/// ts: an svg the browser cannot draw shows a note instead of a blank card
#[test]
fn an_svg_the_browser_cannot_draw_shows_a_note_instead_of_a_blank_card() {
    let code = r#"<svg viewBox="0 0 10 10"><circle r="4"/></svg>"#;
    let mut h = mount(Doc { source: fence("svg", code), undrawable: vec!["r=\"4\"/>".into()], ..Doc::default() });
    assert!(h.click("md-code-0-preview"));
    assert!(h.by_role("image", "SVG preview").is_none());
    assert!(h.by_label(SVG_FAILED).is_some());
}

/// ts: chat Markdown offers Preview on svg fences, render_ui's restricted Markdown does not
#[test]
fn chat_markdown_offers_preview_on_svg_fences_render_ui_s_restricted_markdown_does_not() {
    let content = format!("Here:\n\n```svg\n{SVG}\n```\n");
    assert_eq!(pressed(&mount(Doc { source: content.clone(), ..Doc::default() }), "Preview"), vec![false]);
    assert_eq!(
        pressed(&mount(Doc { source: content, restricted: true, ..Doc::default() }), "Preview"),
        Vec::<bool>::new()
    );
}

#[test]
fn svg_preview_source_adds_the_namespace_only_when_the_root_names_none() {
    let bare = r#"<svg viewBox="0 0 1 1"><g/></svg>"#;
    assert_eq!(
        svg_preview_source(bare, Some("svg")).as_deref(),
        Some(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><g/></svg>"#)
    );
    let prefixed = r#"<svg xmlns:xlink="http://www.w3.org/1999/xlink"><g/></svg>"#;
    assert!(
        svg_preview_source(prefixed, Some("SVG"))
            .is_some_and(|s| s.contains(r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink"#))
    );
    let declared = "<?xml version=\"1.0\"?>\n<!-- made by hand -->\n<!DOCTYPE svg [ <!ENTITY x \"y\"> ]>\n<svg xmlns=\"\"><g/></svg>";
    assert_eq!(svg_preview_source(declared, Some("svg")).as_deref(), Some(declared));
    assert_eq!(svg_preview_source(&format!(" {} ", "x".repeat(1_048_577)), Some("svg")), None);
}
