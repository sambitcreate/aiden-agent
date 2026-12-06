//! port-of: tests/e2e/svg-code-preview.spec.ts
//!
//! Real chat Markdown SVG fenced code blocks in `aiden-desktop`: toggling between code and
//! sandboxed SVG rasterization (including SVGs without `xmlns`) with keyboard and pointer,
//! across light and dark themes, with zero network traffic.

use aiden_e2e::{AppHarness, Options};
use aiden_markdown::code_block::{PREVIEW, SVG_FAILED, SVG_PREVIEW};
use aiden_theme::AppearanceMode;

const DRAWING: &str = "\
```svg
<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 120 60\" width=\"240\" height=\"120\">
  <rect x=\"4\" y=\"4\" width=\"112\" height=\"52\" rx=\"10\" fill=\"none\" stroke=\"#111\" stroke-width=\"3\"/>
  <circle cx=\"34\" cy=\"30\" r=\"14\" fill=\"#2563eb\"/>
  <path d=\"M60 42 L78 18 L96 42 Z\" fill=\"#111\"/>
</svg>
```";

// No xmlns, as agents often write it: the preview adds the namespace so it still draws.
const NO_XMLNS: &str = "\
```svg
<svg viewBox=\"0 0 10 10\"><circle cx=\"5\" cy=\"5\" r=\"4\"/></svg>
```";

fn preview_buttons(app: &AppHarness) -> Vec<String> {
    app.all("button").into_iter().filter(|b| b.name() == Some(PREVIEW)).map(|b| b.key().to_owned()).collect()
}

fn svg_preview_rects(app: &AppHarness) -> Vec<[f32; 4]> {
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.role == "image" && e.label.as_deref() == Some(SVG_PREVIEW))
        .map(|e| e.rect)
        .collect()
}

fn preview_pressed(app: &AppHarness) -> Vec<bool> {
    app.h
        .tree()
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["role"] == "button" && n["name"] == PREVIEW)
        .map(|n| n["states"].as_array().is_some_and(|s| s.iter().any(|v| v == "checked")))
        .collect()
}

/// ts: svg code blocks toggle between code and drawing without a blank card or network
#[test]
fn svg_code_blocks_toggle_between_code_and_drawing_without_a_blank_card_or_network() {
    let content = format!("Here is the drawing:\n\n{DRAWING}\n\nAnd one without a namespace:\n\n{NO_XMLNS}");

    let mut app = AppHarness::launch(Options {
        viewport: (900.0, 1200.0),
        ..Options::default().with_workspace("Aiden E2E workspace")
    });
    app.finish_lm_studio_onboarding();
    let stream = app.provider.enqueue_streamed_reply("Show SVG drawings").expect("enqueue svg reply");
    app.send("Show SVG drawings");
    stream.push(&content);
    stream.finish(false);
    app.wait_until("both Preview toggles visible", |a| preview_buttons(a).len() == 2);

    let toggles = preview_buttons(&app);
    let drawing_toggle = toggles[0].clone();
    let bare_toggle = toggles[1].clone();

    assert_eq!(preview_pressed(&app), vec![false, false]);

    // Keyboard: focus the first toggle and press Enter.
    app.h.focus(&drawing_toggle);
    assert_eq!(app.h.focused().as_deref(), Some(drawing_toggle.as_str()));
    app.press("Enter");

    assert_eq!(preview_pressed(&app), vec![true, false]);
    app.wait_until("first SVG drawing decoded with non-zero dimensions", |a| {
        let previews = a.h.state().shell_cores.svg_previews.borrow();
        !previews.is_empty()
            && previews
                .values()
                .all(|img| img.is_ready() && img.error().is_none() && img.size().is_some_and(|[w, h]| w > 0 && h > 0))
    });
    assert_eq!(svg_preview_rects(&app).len(), 1);
    assert!(!app.has_text_containing(SVG_FAILED));

    // The namespace-less fence is drawn, never a blank card, and never the failure note.
    // Playwright's click moves the pointer onto the toggle's block first, which reveals it.
    app.click_key(&bare_toggle);
    assert_eq!(preview_pressed(&app), vec![true, true]);
    app.wait_until("both SVG drawings decoded with non-zero dimensions", |a| {
        let previews = a.h.state().shell_cores.svg_previews.borrow();
        previews.len() == 2
            && previews
                .values()
                .all(|img| img.is_ready() && img.error().is_none() && img.size().is_some_and(|[w, h]| w > 0 && h > 0))
    });
    let images = svg_preview_rects(&app);
    assert_eq!(images.len(), 2);
    for rect in &images {
        assert!(rect[2] > 0.0 && rect[3] > 0.0, "SVG preview had zero rect: {rect:?}");
    }
    assert!(!app.has_text_containing(SVG_FAILED));

    // Exercise light and dark schemes without errors or blank cards.
    for mode in [AppearanceMode::Light, AppearanceMode::Dark] {
        app.h.update(|s, _| {
            s.appearance.mode = mode;
            s.apply_appearance();
        });
        app.pump();
        assert_eq!(svg_preview_rects(&app).len(), 2);
        assert!(!app.has_text_containing(SVG_FAILED));
    }

    // Toggling the first block back restores the code view containing `<circle`.
    app.h.focus(&drawing_toggle);
    app.press("Enter");
    assert_eq!(preview_pressed(&app), vec![false, true]);
    assert!(app.has_text_containing("<circle"));
}
