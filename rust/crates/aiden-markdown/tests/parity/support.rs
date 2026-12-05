//! A mounted chat Markdown document with recorded events.

use std::cell::RefCell;
use std::collections::BTreeSet;

use aiden_markdown::{ChatMarkdown, MarkdownEvent, MarkdownTheme, SvgDrawing};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use rune::{Cx, El, col};

thread_local! {
    /// Every SVG source the preview rasterizer was asked for.
    pub static DRAWN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

#[derive(Default)]
pub struct Doc {
    pub source: String,
    pub restricted: bool,
    pub streaming: bool,
    pub previews: BTreeSet<usize>,
    /// Sources the fake rasterizer cannot draw.
    pub undrawable: Vec<String>,
    pub events: Vec<MarkdownEvent>,
}

fn view(s: &Doc, _: &mut Cx<Doc>) -> El {
    let theme = MarkdownTheme::fallback(Scheme::Light);
    let undrawable = s.undrawable.clone();
    col().w(560.0).child(
        ChatMarkdown::<Doc>::new("md", s.source.clone())
            .restricted(s.restricted)
            .streaming(s.streaming)
            .previews(s.previews.clone())
            .svg(move |src| {
                DRAWN.with_borrow_mut(|d| d.push(src.to_owned()));
                if undrawable.iter().any(|u| src.contains(u.as_str())) {
                    SvgDrawing::Failed
                } else {
                    SvgDrawing::Pending
                }
            })
            .on_event(|s: &mut Doc, e, _| {
                if let MarkdownEvent::TogglePreview(i) = e
                    && !s.previews.remove(&i)
                {
                    s.previews.insert(i);
                }
                s.events.push(e);
            })
            .build(&theme),
    )
}

pub fn mount(doc: Doc) -> Harness<Doc> {
    Harness::mount(doc, view, (600.0, 800.0), false)
}

/// `aria-pressed` of the named buttons, in order.
pub fn pressed(h: &Harness<Doc>, name: &str) -> Vec<bool> {
    h.tree()
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["role"] == "button" && n["name"] == name)
        .map(|n| n["states"].as_array().is_some_and(|s| s.iter().any(|v| v == "checked")))
        .collect()
}

/// Every text a live element shows, bidi isolates removed.
pub fn texts(h: &Harness<Doc>) -> Vec<String> {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting)
        .filter_map(|e| e.text)
        .map(|t| t.chars().filter(|c| !('\u{2066}'..='\u{2069}').contains(c)).collect())
        .collect()
}
