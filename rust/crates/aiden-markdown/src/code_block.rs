//! `CodeBlock` (`renderer/components/code-block.tsx`) and `svgPreviewSource`
//! (`renderer/lib/svg-fence-preview.ts`): the fence header (label, Preview, Copy) around
//! rune-kit's highlighted code card.

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use rune::{El, TextStyle, col, el, row, text};

use crate::theme::MarkdownTheme;

/// Copy action label.
pub const COPY_CODE: &str = "Copy code";
/// Copy feedback label.
pub const COPIED: &str = "Copied";
/// Preview toggle label (`aria-label`).
pub const PREVIEW: &str = "Preview";
/// Preview toggle tooltip while the drawing shows.
pub const SHOW_CODE: &str = "Show code";
/// The drawing's accessible name.
pub const SVG_PREVIEW: &str = "SVG preview";
/// What a drawing that cannot be decoded shows.
pub const SVG_FAILED: &str = "Couldn't draw this SVG.";
/// The header label of an unlabeled fence.
pub const PLAIN_LABEL: &str = "text";

/// `SVG_PREVIEW_MAX_BYTES`.
pub const SVG_PREVIEW_MAX_BYTES: usize = 1_048_576;
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";

fn skip_comments(mut s: &str) -> &str {
    while let Some(rest) = s.strip_prefix("<!--") {
        match rest.find("-->") {
            Some(end) => s = rest[end + 3..].trim_start(),
            None => return s,
        }
    }
    s
}

/// `LEADING_PROLOG`: an XML declaration, comments and a doctype before the root element.
fn strip_prolog(source: &str) -> &str {
    let mut s = source;
    if let Some(rest) = s.strip_prefix("<?xml")
        && let Some(end) = rest.find("?>")
    {
        s = rest[end + 2..].trim_start();
    }
    s = skip_comments(s);
    if let Some(rest) = s.strip_prefix("<!DOCTYPE") {
        let mut end = None;
        let mut depth = 0;
        for (i, c) in rest.char_indices() {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                '>' if depth <= 0 => {
                    end = Some(i);
                    break;
                }
                _ => {}
            }
        }
        if let Some(end) = end {
            s = rest[end + 1..].trim_start();
        }
    }
    skip_comments(s)
}

/// The root start tag, allowing `>` inside quoted attribute values.
fn root_start_tag(body: &str) -> &str {
    let mut quote = None;
    for (i, c) in body.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return &body[..=i],
            _ => {}
        }
    }
    ""
}

/// `\sxmlns\s*=` in the unquoted root tag (`xmlns:xlink` names a prefix, not the default).
fn names_default_namespace(tag: &str) -> bool {
    tag.match_indices("xmlns")
        .any(|(i, _)| tag[..i].ends_with(char::is_whitespace) && tag[i + 5..].trim_start().starts_with('='))
}

fn unquoted(tag: &str) -> String {
    let mut out = String::new();
    let mut quote = None;
    for c in tag.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, c) => out.push(c),
        }
    }
    out
}

/// `svgPreviewSource` without the `data:` wrapping: the SVG to draw (namespace added when the
/// root names none), or `None` when the fence is not a whole `svg` document.
pub fn svg_preview_source(code: &str, lang: Option<&str>) -> Option<String> {
    if !lang.is_some_and(|l| l.eq_ignore_ascii_case("svg")) {
        return None;
    }
    if code.len() > SVG_PREVIEW_MAX_BYTES {
        return None;
    }
    let source = code.trim();
    let body = strip_prolog(source);
    let starts =
        body.strip_prefix("<svg").is_some_and(|r| r.starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/'));
    if !starts || !body.ends_with("</svg>") {
        return None;
    }
    let has_xmlns = names_default_namespace(&unquoted(root_start_tag(body)));
    if has_xmlns {
        return Some(source.to_owned());
    }
    let root_at = source.len() - body.len() + "<svg".len();
    Some(format!("{} xmlns=\"{SVG_NAMESPACE}\"{}", &source[..root_at], &source[root_at..]))
}

/// What the host's SVG rasterizer has for a preview source.
#[derive(Clone)]
pub enum SvgDrawing {
    /// Still decoding.
    Pending,
    /// The drawing.
    Ready(rune::Image),
    /// It could not be drawn.
    Failed,
}

/// One fence's header state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeBlockModel {
    /// The fence's language as written.
    pub language: Option<String>,
    /// The fence is still streaming (`plain`): no highlighting and no Preview.
    pub open: bool,
    /// Chat Markdown (not `render_ui`'s restricted variant).
    pub previewable: bool,
    /// The SVG a Preview would draw.
    pub preview: Option<String>,
}

impl CodeBlockModel {
    pub fn new(code: &str, language: Option<&str>, open: bool, previewable: bool) -> Self {
        let preview = if previewable && !open { svg_preview_source(code, language) } else { None };
        Self { language: language.map(str::to_owned), open, previewable, preview }
    }

    /// The header label: the language as written, or `text`.
    pub fn label(&self) -> String {
        match self.language.as_deref() {
            Some(l) if !l.is_empty() => l.to_uppercase(),
            _ => PLAIN_LABEL.to_uppercase(),
        }
    }

    /// Whether the header offers the Preview toggle.
    pub fn offers_preview(&self) -> bool {
        self.preview.is_some()
    }
}

/// What the header buttons do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeAction {
    TogglePreview,
    Copy(String),
}

/// The framed block: header row over the code card, or over the drawing while previewing.
#[allow(clippy::too_many_arguments, reason = "a view function over its parts")]
pub fn frame<S: 'static>(
    key: &str,
    model: &CodeBlockModel,
    code: &str,
    card: El,
    previewing: bool,
    drawing: Option<SvgDrawing>,
    copied: bool,
    on_action: impl Fn(&mut S, CodeAction, &mut rune::Tx) + Clone + 'static,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let label_font =
        TextStyle { size: t.mini.size, line_height: t.mini.line_height, tracking: t.mini.size * 0.025, ..t.code };
    let mut actions = row().items_center().gap(2.0);
    let show_preview = previewing && model.offers_preview();
    if model.offers_preview() {
        let act = on_action.clone();
        let icon = if show_preview { &aiden_icons::lucide::CODE } else { &aiden_icons::lucide::EYE };
        actions = actions.child(
            Button::<S>::new(format!("{key}-preview"), PREVIEW)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(icon)
                .icon_only()
                .pressed(show_preview)
                .reduced(theme.reduced_motion)
                .on_press(move |s, tx| act(s, CodeAction::TogglePreview, tx))
                .build(p, t)
                .help(if show_preview { SHOW_CODE } else { PREVIEW })
                .group_opacity(if show_preview { 1.0 } else { 0.0 }, 1.0),
        );
    }
    let copy_text = code.to_owned();
    let act = on_action;
    actions = actions.child(
        Button::<S>::new(format!("{key}-copy"), if copied { COPIED } else { COPY_CODE })
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(if copied { &aiden_icons::lucide::CHECK } else { &aiden_icons::lucide::COPY })
            .icon_only()
            .reduced(theme.reduced_motion)
            .on_press(move |s, tx| act(s, CodeAction::Copy(copy_text.clone()), tx))
            .build(p, t)
            .group_opacity(if copied { 1.0 } else { 0.0 }, 1.0),
    );
    let header = row()
        .key(format!("{key}-header"))
        .items_center()
        .justify_between()
        .px(12.0)
        .py(4.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator.alpha(0.6))
        .child(text(model.label()).font(label_font).color(p.text3).nowrap())
        .child(actions);
    let body = if show_preview {
        let inner = match drawing {
            Some(SvgDrawing::Failed) => text(SVG_FAILED).font(t.small).color(p.text2),
            Some(SvgDrawing::Ready(image)) => {
                let mut img = el()
                    .role("image")
                    .label(SVG_PREVIEW)
                    .w_full()
                    .max_h(512.0)
                    .radius(RADII.card)
                    .fill(rune::Color::WHITE)
                    .padding(12.0)
                    .pixels(image.pixels());
                if let Some([w, h]) = image.size() {
                    img = img.max_w(w as f32).aspect_ratio(w as f32 / h.max(1) as f32);
                }
                img
            }
            _ => el().role("image").label(SVG_PREVIEW).w(64.0).h(64.0).radius(RADII.card).fill(rune::Color::WHITE),
        };
        col().key(format!("{key}-preview-body")).padding(12.0).items_center().child(inner)
    } else {
        card
    };
    col()
        .key(key.to_owned())
        .role("group")
        .hover_group()
        .w_full()
        .radius(RADII.card)
        .clip_rounded(RADII.card)
        .fill(p.well)
        .child(header)
        .child(body)
}
