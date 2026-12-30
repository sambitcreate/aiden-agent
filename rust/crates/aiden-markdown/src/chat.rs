//! `Markdown` / `MarkdownInline` (`renderer/components/markdown.tsx`): chat Markdown on
//! `rune_kit::Markdown`, with Aiden's code frame, highlighter, link routing and image consent.
//!
//! Math (master plan 8.3): the host hands every message one shared [`MathTypesetter`]. While it
//! is unloaded the document shows `$…$` as typed; after [`ChatMarkdown::math`] is given a loaded
//! engine each `$…$`/`$$…$$` is replaced with its typeset text before Markdown parses it, so the
//! transcript view never sees the TeX source. Once loaded, a re-parse reuses the cached formulas
//! and a streaming document leaves its trailing partial formula out of the cache.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use aiden_ui::Type;
use aiden_ui::components::button::{Button, Size, Variant};
use rune::{El, Tx, col, el, row, text};
use rune_kit::syntax::{Highlighter, Paint};
use rune_kit::{InlineDecorations, Markdown};

use crate::code_block::{self, CodeAction, CodeBlockModel, SvgDrawing};
use crate::highlight::{highlight_fence_packed, highlight_grammar_packed, resolve_highlight_language_for_path};
use crate::images::{ImageRef, Inline, Segment, segment};
use crate::margins;
use crate::math::MathTypesetter;
use crate::mermaid::{self, DiagramAction, diagram_title};
use crate::strings::{EXTERNAL_IMAGE, LOAD_IMAGE, LOADING_IMAGE};
use crate::theme::MarkdownTheme;

/// What a reader did inside the Markdown; the transcript turns these into host effects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownEvent {
    /// A link was activated (the host opens it through its router).
    OpenLink(String),
    /// A link was right-clicked (or control-clicked): the host shows its link menu
    /// (`LinkOpenerProvider`'s `onContextMenu`) at `at`, the pointer in window points rounded
    /// to whole points (`event.clientX`/`clientY`).
    LinkContextMenu { url: String, at: (i32, i32) },
    /// A code block's Copy (block index counted over the whole document).
    Copy { block: usize, text: String },
    /// A code block's Preview toggle.
    TogglePreview(usize),
    /// The reader asked to load an external image (exact source as written).
    LoadImage(String),
    /// The reader asked to expand a native Mermaid diagram into the zoom lightbox.
    OpenDiagram { block: usize, source: String, title: String, trigger_key: String },
}

/// What the host has for one external image source in this document's scope.
#[derive(Clone)]
pub enum ImageView {
    /// Not loaded: the consent placeholder.
    Placeholder { loading: bool, error: Option<String> },
    /// Loaded.
    Loaded(rune::Image),
}

impl Default for ImageView {
    fn default() -> Self {
        ImageView::Placeholder { loading: false, error: None }
    }
}

/// The streaming word fade, `STREAMING_REVEAL_FADE_MS` (450 ms).
pub const REVEAL_WORD_FADE: f32 = 0.45;

type EventFn<S> = Rc<dyn Fn(&mut S, MarkdownEvent, &mut Tx)>;

/// A chat Markdown document.
pub struct ChatMarkdown<S> {
    source: String,
    key: String,
    restricted: bool,
    inline: bool,
    streaming: bool,
    searched: bool,
    previews: Rc<BTreeSet<usize>>,
    copied: Option<usize>,
    images: Rc<dyn Fn(&str) -> ImageView>,
    svg: Rc<dyn Fn(&str) -> SvgDrawing>,
    /// The host's shared math engine; an unloaded one leaves `$…$` as typed.
    math: Rc<RefCell<MathTypesetter>>,
    on_event: EventFn<S>,
}

/// The Highlighter every Aiden code card and diff view paints with (hljs classes onto the six
/// tokens), backed by the incremental [`crate::highlight::AidenSyntaxPool`] and 12-byte
/// [`crate::highlight::PackedSpan`]s.
pub fn aiden_highlighter() -> Highlighter {
    Highlighter::new(|lang, code| {
        highlight_fence_packed(lang, code)
            .into_iter()
            .filter_map(|span| Some((span.range(), Paint::Kind(span.token()?.kind()))))
            .collect()
    })
    .key("aiden-hljs-v2-pooled")
}

/// [`aiden_highlighter`] for the file at `path`. A file whose grammar Aiden knows by its name is
/// always read in it; for any other the caller names the language of each piece of code.
pub fn aiden_file_highlighter(path: &str) -> Highlighter {
    let Some(grammar) = resolve_highlight_language_for_path(path) else { return aiden_highlighter() };
    Highlighter::new(move |_, code| {
        highlight_grammar_packed(grammar, code)
            .into_iter()
            .filter_map(|span| Some((span.range(), Paint::Kind(span.token()?.kind()))))
            .collect()
    })
    .key(format!("aiden-hljs-v2-pooled:{grammar}"))
}

impl<S: 'static> ChatMarkdown<S> {
    /// Chat Markdown for `source`, keyed `key`.
    pub fn new(key: impl Into<String>, source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            key: key.into(),
            restricted: false,
            inline: false,
            streaming: false,
            searched: false,
            previews: Rc::new(BTreeSet::new()),
            copied: None,
            images: Rc::new(|_| ImageView::default()),
            svg: Rc::new(|_| SvgDrawing::Pending),
            math: Rc::new(RefCell::new(MathTypesetter::new())),
            on_event: Rc::new(|_, _, _| {}),
        }
    }

    /// `render_ui`'s restricted Markdown: no SVG Preview, no image loading.
    pub fn restricted(mut self, on: bool) -> Self {
        self.restricted = on;
        self
    }

    /// `MarkdownInline`: no block margins.
    pub fn inline(mut self, on: bool) -> Self {
        self.inline = on;
        self
    }

    /// The source is a streamed prefix: what is still open at its end, a fence or a formula, may
    /// go on. An open fence has its colours already.
    pub fn streaming(mut self, on: bool) -> Self {
        self.streaming = on;
        self
    }

    /// Someone looks for words in the document. The kit keeps a settled block's drawing between
    /// frames, and `El::highlight_texts` leaves a kept drawing alone, so every block is drawn anew.
    pub fn searched(mut self, on: bool) -> Self {
        self.searched = on;
        self
    }

    /// The code blocks currently showing their drawing.
    pub fn previews(mut self, previews: BTreeSet<usize>) -> Self {
        self.previews = Rc::new(previews);
        self
    }

    /// The code block whose Copy just succeeded.
    pub fn copied(mut self, block: Option<usize>) -> Self {
        self.copied = block;
        self
    }

    /// The host's state for each external image source.
    pub fn images(mut self, f: impl Fn(&str) -> ImageView + 'static) -> Self {
        self.images = Rc::new(f);
        self
    }

    /// The host's SVG rasterizer for previews.
    pub fn svg(mut self, f: impl Fn(&str) -> SvgDrawing + 'static) -> Self {
        self.svg = Rc::new(f);
        self
    }

    /// The chat's shared math engine (`subscribeMarkdownMath`'s module engine in TS). A loaded
    /// engine typesets every formula in this document and caches it for the next parse.
    pub fn math(mut self, engine: Rc<RefCell<MathTypesetter>>) -> Self {
        self.math = engine;
        self
    }

    /// Where reader actions go.
    pub fn on_event(mut self, f: impl Fn(&mut S, MarkdownEvent, &mut Tx) + 'static) -> Self {
        self.on_event = Rc::new(f);
        self
    }

    fn markdown(&self, src: String, fence_offset: usize, theme: &MarkdownTheme, part: &str) -> El {
        // `markdownMathPlugins`: a loaded engine replaces each formula with its typeset output
        // before Markdown parses the document; plain text passes through untouched.
        // A reply without `$` (most of them) skips the engine and keeps its own buffer, so a view
        // build never copies plain text; formulas are cached, so only new ones typeset.
        let src = if crate::math::content_may_contain_math(&src) && self.math.borrow().is_loaded() {
            self.math.borrow_mut().render_content(&src, self.streaming)
        } else {
            src
        };
        let src = match crate::math::without_kit_math(&src) {
            Cow::Borrowed(_) => src,
            Cow::Owned(plain) => plain,
        };
        let mut style = theme
            .style()
            .code_block(aiden_ui::pal::CLEAR, aiden_ui::pal::CLEAR)
            .code_block_padding(
                crate::theme::CODE_PAD - crate::theme::CODE_FRAME_BORDER,
                crate::theme::CODE_PAD - crate::theme::CODE_FRAME_BORDER,
            )
            .code_block_radius(0.0);
        if self.inline {
            style = style.paragraph_margin(0.0, 0.0);
        }
        let on_link = self.on_event.clone();
        let on_link_menu = self.on_event.clone();
        let mut md = Markdown::new(src)
            .style(style.clone())
            .streaming(self.streaming)
            .streaming_motion(!theme.reduced_motion)
            .highlighter(aiden_highlighter())
            .selectable(true)
            .on_link_tx(move |s: &mut S, url: &str, tx: &mut Tx| {
                on_link(s, MarkdownEvent::OpenLink(url.to_owned()), tx)
            })
            .on_link_secondary(move |s: &mut S, url: &str, at: rune::PointerPress, tx: &mut Tx| {
                let at = (at.x.round() as i32, at.y.round() as i32);
                on_link_menu(s, MarkdownEvent::LinkContextMenu { url: url.to_owned(), at }, tx)
            });
        if self.streaming && !theme.reduced_motion {
            md = md.reveal(REVEAL_WORD_FADE);
        }
        if self.searched || theme.searched {
            // A hook that holds something and has no key is what keeps the kit from keeping blocks.
            let held = Rc::clone(&self.previews);
            md = md.on_inline_text(move |_, _| {
                let _ = &held;
                InlineDecorations::default()
            });
        }
        let key = format!("{}{part}", self.key);
        let previewable = !self.restricted;
        let previews = self.previews.clone();
        let copied = self.copied;
        let svg = self.svg.clone();
        let on_event = self.on_event.clone();
        let theme_copy = *theme;
        let diag_key = key.clone();
        let diag_event = self.on_event.clone();
        let diag_theme = *theme;
        md = md
            .diagram_frame_key((copied, previewable, diag_theme.pal.dark, diag_theme.reduced_motion))
            .diagram_frame(move |card, frame| {
                let index = fence_offset + frame.index;
                let title = diagram_title(frame.source);
                let source = frame.source.to_owned();
                let on_event = diag_event.clone();
                mermaid::frame::<S>(
                    &format!("{diag_key}-diagram-{index}"),
                    title,
                    frame.source,
                    card,
                    copied == Some(index),
                    previewable && !frame.open,
                    move |s, action, tx| match action {
                        DiagramAction::Expand { trigger_key } => on_event(
                            s,
                            MarkdownEvent::OpenDiagram {
                                block: index,
                                source: source.clone(),
                                title: title.to_owned(),
                                trigger_key,
                            },
                            tx,
                        ),
                        DiagramAction::Copy(text) => on_event(s, MarkdownEvent::Copy { block: index, text }, tx),
                    },
                    &diag_theme,
                )
            })
            .code_frame(move |card, frame| {
                let index = fence_offset + frame.index;
                let model = CodeBlockModel::new(frame.source, frame.language, frame.open, previewable);
                let previewing = previews.contains(&index);
                let drawing = if previewing { model.preview.as_deref().map(|s| svg(s)) } else { None };
                let on_event = on_event.clone();
                code_block::frame::<S>(
                    &format!("{key}-code-{index}"),
                    &model,
                    frame.source,
                    card,
                    previewing,
                    drawing,
                    copied == Some(index),
                    move |s, action, tx| match action {
                        CodeAction::TogglePreview => on_event(s, MarkdownEvent::TogglePreview(index), tx),
                        CodeAction::Copy(text) => on_event(s, MarkdownEvent::Copy { block: index, text }, tx),
                    },
                    &theme_copy,
                )
            });
        md.render(&style)
    }

    fn image(&self, key: &str, image: &ImageRef, theme: &MarkdownTheme) -> El {
        let p = &theme.pal;
        let t = &theme.ty;
        if self.restricted || !image.is_external() {
            return if image.alt.is_empty() {
                el()
            } else {
                text(image.alt.clone()).font(theme.prose_font()).color(p.text2)
            };
        }
        match (self.images)(&image.src) {
            ImageView::Loaded(picture) => {
                let mut e = el()
                    .key(key.to_owned())
                    .role("image")
                    .label(image.alt.clone())
                    .w_full()
                    .max_h(512.0)
                    .radius(aiden_theme::generated::RADII.card)
                    .pixels(picture.pixels());
                if let Some([w, h]) = picture.size() {
                    e = e.max_w(w as f32).aspect_ratio(w as f32 / h.max(1) as f32);
                }
                if let Some(title) = &image.title {
                    e = e.help(title.clone());
                }
                e
            }
            ImageView::Placeholder { loading, error } => {
                let host = aiden_transcript_core_placeholder(&image.src, &image.alt);
                let description = format!("{key}-description");
                let src = image.src.clone();
                let on_event = self.on_event.clone();
                // The button sits in the prose and inherits its size; `button` sets none of its own.
                let label = Type { button: rune::TextStyle { size: theme.prose_font().size, ..t.button }, ..*t };
                let mut chip = row()
                    .key(key.to_owned())
                    .flex_wrap()
                    .items_center()
                    .gap(8.0)
                    .radius(aiden_theme::generated::RADII.card)
                    .fill(p.control)
                    .px(12.0)
                    .py(8.0)
                    .child(
                        rune::rich(
                            format!("{} ({})", host.0, host.1),
                            vec![rune::Span::new(host.0.len() + 1, host.0.len() + host.1.len() + 3).color(p.text3)],
                        )
                        .key(description.clone())
                        .font(t.small)
                        .color(p.text2),
                    )
                    .child(
                        Button::<S>::new(format!("{key}-load"), if loading { LOADING_IMAGE } else { LOAD_IMAGE })
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .disabled(loading)
                            .reduced(theme.reduced_motion)
                            .on_press(move |s, tx| on_event(s, MarkdownEvent::LoadImage(src.clone()), tx))
                            .build(p, &label)
                            .press_on_return()
                            .described_by(description),
                    );
                if let Some(title) = &image.title {
                    chip = chip.help(title.clone());
                }
                if let Some(error) = error {
                    chip = chip.child(text(error).role("status").font(t.small).color(p.text2).w_full());
                }
                chip
            }
        }
    }

    /// Builds the document.
    pub fn build(&self, theme: &MarkdownTheme) -> El {
        let mut doc = col().key(self.key.clone()).w_full();
        let mut fences = 0;
        let mut image_index = 0;
        for (i, seg) in segment(&self.source).into_iter().enumerate() {
            match seg {
                Segment::Markdown(src) => {
                    let (n, top, bottom) = margins::scan(&src);
                    let part = if i == 0 { String::new() } else { format!("-part-{i}") };
                    let mut rendered = self.markdown(src, fences, theme, &part);
                    if !self.inline {
                        rendered = rendered.pt(top).pb(bottom);
                    }
                    doc = doc.child(rendered);
                    fences += n;
                }
                Segment::Paragraph(parts) => {
                    let mut flow =
                        row().key(format!("{}-para-{i}", self.key)).flex_wrap().items_center().gap(4.0).w_full();
                    for (j, part) in parts.into_iter().enumerate() {
                        flow = flow.child(match part {
                            Inline::Text(t) => {
                                let mut inline_self = ChatMarkdown::<S> { inline: true, ..self.clone_handlers() };
                                inline_self.source = t.clone();
                                inline_self.markdown(t, fences, theme, &format!("-para-{i}-{j}"))
                            }
                            Inline::Image(image) => {
                                let key = format!("{}-image-{image_index}", self.key);
                                image_index += 1;
                                self.image(&key, &image, theme)
                            }
                        });
                    }
                    doc = doc.child(flow);
                }
            }
        }
        doc
    }

    fn clone_handlers(&self) -> ChatMarkdown<S> {
        ChatMarkdown {
            source: String::new(),
            key: self.key.clone(),
            restricted: self.restricted,
            inline: self.inline,
            streaming: self.streaming,
            searched: self.searched,
            previews: self.previews.clone(),
            copied: self.copied,
            images: self.images.clone(),
            svg: self.svg.clone(),
            math: self.math.clone(),
            on_event: self.on_event.clone(),
        }
    }
}

/// The placeholder label and host for an external image (`alt (host)`).
fn aiden_transcript_core_placeholder(src: &str, alt: &str) -> (String, String) {
    let label = if alt.is_empty() { EXTERNAL_IMAGE.to_owned() } else { alt.to_owned() };
    let absolute = if src.starts_with("//") { format!("https:{src}") } else { src.to_owned() };
    let host = url_host(&absolute).unwrap_or_else(|| EXTERNAL_IMAGE.to_owned());
    (label, host)
}

/// `new URL(src).host`: host plus a non-default port.
fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    (!authority.is_empty()).then(|| authority.to_lowercase())
}
