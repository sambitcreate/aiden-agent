//! `MARKDOWN_CLASSNAME` (`renderer/components/markdown.tsx`) and the `.hljs-*` rules of
//! `styles.css` as a `rune_kit::MarkdownStyle` built from the applied tokens.

use aiden_theme::generated::RADII;
use aiden_theme::statics::Cascade;
use aiden_theme::{AppliedAppearance, Scheme};
use aiden_ui::pal::{CLEAR, opaque_over, to_color};
use aiden_ui::{Pal, Type};
use rune::{Color, TextStyle};
use rune_kit::MarkdownStyle;
use rune_kit::syntax::Syntax;

use crate::highlight::SyntaxToken;

/// The six `--syntax-*` colours plus `--support-red` (hljs deletions).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyntaxColors {
    pub comment: Color,
    pub keyword: Color,
    pub string: Color,
    pub number: Color,
    pub title: Color,
    pub variable: Color,
    pub deletion: Color,
}

impl SyntaxColors {
    /// The colours of a cascade (resolved tokens override the static block).
    pub fn from_cascade(c: Cascade<'_>) -> Self {
        let k = |name: &str| c.color(name).map_or(CLEAR, to_color);
        Self {
            comment: k("--syntax-comment"),
            keyword: k("--syntax-keyword"),
            string: k("--syntax-string"),
            number: k("--syntax-number"),
            title: k("--syntax-title"),
            variable: k("--syntax-variable"),
            deletion: k("--support-red"),
        }
    }

    /// The colour a token paints in.
    pub fn of(&self, token: SyntaxToken) -> Color {
        match token {
            SyntaxToken::Comment => self.comment,
            SyntaxToken::Keyword => self.keyword,
            SyntaxToken::String => self.string,
            SyntaxToken::Number => self.number,
            SyntaxToken::Title => self.title,
            SyntaxToken::Variable => self.variable,
            SyntaxToken::Deletion => self.deletion,
        }
    }
}

/// Everything the transcript's Markdown is drawn from.
#[derive(Clone, Copy, Debug)]
pub struct MarkdownTheme {
    pub pal: Pal,
    pub ty: Type,
    pub syntax: SyntaxColors,
    /// Aiden's folded Reduce Motion: no streaming word fade.
    pub reduced_motion: bool,
    /// Find is open on what is drawn: see [`MarkdownTheme::searched`].
    pub searched: bool,
}

/// `text-[calc(var(--font-ui-size)+1px)]`.
pub const PROSE_SIZE_OFFSET: f32 = 1.0;
/// `leading-[1.56]`.
pub const PROSE_LINE_HEIGHT: f32 = 1.56;
/// `leading-relaxed` on code blocks.
pub const CODE_LINE_HEIGHT: f32 = 1.625;
/// `[&_p]:my-3`, lists `my-3`, `hr my-3`.
pub const BLOCK_MARGIN: f32 = 12.0;
/// `CodeBlock` `my-2`.
pub const CODE_BLOCK_MARGIN: f32 = 8.0;
/// `pl-6` list indent and `my-1.5` item gap.
pub const LIST_INDENT: f32 = 24.0;
pub const LIST_ITEM_GAP: f32 = 6.0;
/// Blockquote `border-l-2` and `pl-3.5`.
pub const QUOTE_RULE: f32 = 2.0;
pub const QUOTE_PAD: f32 = 14.0;
/// Inline code: `px-1.5`, `rounded-md`. Its size is the code size setting, not the class's
/// `text-[0.9em]`: the unlayered `:where(code)` rule (`renderer/styles.css:397-400`) wins over the
/// utilities layer.
pub const INLINE_CODE_PAD: f32 = 6.0;
/// `pre p-3`.
pub const CODE_PAD: f32 = 12.0;
/// rune-kit lays every fenced code card out inside a `.border(0.5, ..).border_layout()` frame
/// (`markdown/render/code.rs`), and its padding sits inside that border; React's `<pre>` has
/// `p-3` and no border. The chat card paints that border clear and pads by
/// `CODE_PAD - CODE_FRAME_BORDER`, so the code sits `CODE_PAD` from the card's edge as in React
/// (exact at the 2x contract, where the 0.5 pt border is one device pixel).
pub const CODE_FRAME_BORDER: f32 = 0.5;
/// `[&_td]:py-1` and `[&_td]:border-b`: rune-kit draws a table's rules 0.5 pt high
/// (`markdown/table/rows.rs`), a CSS border is 1 px. The other half point goes to the padding, so
/// that a row is as high as in React.
pub const TABLE_CELL_PAD_Y: f32 = 4.0 + (1.0 - TABLE_RULE) / 2.0;
const TABLE_RULE: f32 = 0.5;
/// Heading sizes in em: h1 1.22, h2 1.12, h3+ 1.
pub const HEADING_EM: [f32; 3] = [1.22, 1.12, 1.0];
/// Heading margins `mt-6/mt-5/mt-4`, `mb-2/mb-2/mb-1.5`.
pub const HEADING_MARGINS: [(f32, f32); 3] = [(24.0, 8.0), (20.0, 8.0), (16.0, 6.0)];
/// `max-w-[72ch]` on paragraphs, in em of the prose font (the system font's `0` advance is
/// 0.6 em at text sizes).
pub const PROSE_MEASURE_EM: f32 = 72.0 * 0.6;

impl MarkdownTheme {
    /// The theme of an applied appearance.
    pub fn new(applied: &AppliedAppearance, reduced_motion: bool) -> Self {
        Self {
            pal: Pal::new(applied),
            ty: Type::of(applied),
            syntax: SyntaxColors::from_cascade(Cascade::applied(applied.scheme, &applied.tokens)),
            reduced_motion,
            searched: false,
        }
    }

    /// For a page whose matches are marked with `El::highlight_texts` after it is built. That
    /// never looks into a block the kit kept from an earlier frame, so while Find is open every
    /// block is built again.
    #[must_use]
    pub fn searched(self, on: bool) -> Self {
        Self { searched: on, ..self }
    }

    /// The static fallbacks of a scheme at the default 14/12 type scale.
    pub fn fallback(scheme: Scheme) -> Self {
        Self {
            pal: Pal::fallback(scheme),
            ty: Type::at(14.0, 12.0),
            syntax: SyntaxColors::from_cascade(Cascade::fallback(scheme)),
            reduced_motion: false,
            searched: false,
        }
    }

    /// The prose font: UI size + 1 at line height 1.56.
    pub fn prose_font(&self) -> TextStyle {
        let size = self.ty.ui_font_size + PROSE_SIZE_OFFSET;
        TextStyle { size, line_height: size * PROSE_LINE_HEIGHT, ..self.ty.regular }
    }

    /// The code-block font: the code size at `leading-relaxed`.
    pub fn code_font(&self) -> TextStyle {
        TextStyle { line_height: self.ty.code.size * CODE_LINE_HEIGHT, ..self.ty.code }
    }

    /// The `rune_kit` style.
    pub fn style(&self) -> MarkdownStyle {
        let p = &self.pal;
        let body = self.prose_font();
        // Flatten diagram surfaces over the opaque window base so overlapping Mermaid edges never
        // brighten at intersections (`MarkdownStyle::diagram_surface` contract).
        let diagram_surface = opaque_over(p.well, p.window_base);
        let diagram_node = opaque_over(p.popover, diagram_surface);
        let diagram_cluster = opaque_over(p.control, diagram_surface);
        let diagram_note = opaque_over(p.support[2].fill.alpha(if p.dark { 0.18 } else { 0.14 }), diagram_surface);
        let diagram_note_border = p.support[2].fill.alpha(if p.dark { 0.45 } else { 0.35 });
        let mut style = MarkdownStyle::neutral(p.dark)
            .text(p.text)
            // List markers; `::marker` takes the item's own colour.
            .muted(p.text)
            .link(p.accent_text)
            .link_underline(p.accent_text)
            .inline_code_bg(p.well)
            .inline_code_text(p.text)
            .inline_code_font(self.ty.code.size / body.size, self.ty.code.weight)
            .inline_code_pad(INLINE_CODE_PAD)
            .code_block(p.well, p.well)
            .code_block_padding(CODE_PAD, CODE_PAD)
            .code_block_radius(RADII.card)
            .code_block_font(self.code_font())
            .code_margin(CODE_BLOCK_MARGIN, CODE_BLOCK_MARGIN)
            .paragraph_margin(0.0, 0.0)
            .list(LIST_INDENT, LIST_ITEM_GAP)
            .list_margin(BLOCK_MARGIN, BLOCK_MARGIN)
            .list_markers_outside(true)
            .quote(p.separator, QUOTE_RULE, QUOTE_PAD, p.text2)
            .quote_margin(BLOCK_MARGIN, BLOCK_MARGIN)
            .rule(p.separator)
            .rule_margin(BLOCK_MARGIN, BLOCK_MARGIN)
            .table_margin(CODE_BLOCK_MARGIN, CODE_BLOCK_MARGIN)
            .table_outline(None)
            .table_header_fill(CLEAR)
            .table_header_rule(p.separator)
            // `<th>` keeps the browser's bold and the reply's colour.
            .table_header_weight(700.0)
            .table_header_text(p.text)
            .table_rules(p.separator.alpha(p.separator.a * 0.5))
            .table_cell_padding(8.0, TABLE_CELL_PAD_Y)
            .body_font(body)
            .heading_color(p.text)
            .lead_heading_margin(true)
            .strong_weight(600.0)
            .prose_width(body.size * PROSE_MEASURE_EM)
            .diagram(diagram_node, p.separator, p.text2)
            .diagram_surface(diagram_surface, p.separator, diagram_cluster)
            .diagram_note(diagram_note, diagram_note_border)
            .diagram_font(self.ty.small)
            .diagram_hover(p.accent_text, true)
            .diagram_max_width(body.size * PROSE_MEASURE_EM)
            .syntax(Syntax::Comment, self.syntax.comment)
            .syntax(Syntax::Keyword, self.syntax.keyword)
            .syntax(Syntax::String, self.syntax.string)
            .syntax(Syntax::Number, self.syntax.number)
            .syntax(Syntax::Heading, self.syntax.title)
            .syntax(Syntax::Variable, self.syntax.variable)
            .syntax(Syntax::Deleted, self.syntax.deletion);
        for (i, (em, (top, bottom))) in HEADING_EM.iter().zip(HEADING_MARGINS).enumerate() {
            let size = body.size * em;
            let font = TextStyle { size, weight: 600.0, line_height: size * PROSE_LINE_HEIGHT, ..body };
            let levels: &[u8] = if i == 2 { &[3, 4, 5, 6] } else { &[(i + 1) as u8] };
            for level in levels {
                style = style.heading_font(*level, font).heading_margin(*level, top, bottom);
            }
        }
        style
    }

    /// The restricted variant (`render_ui`): same type, no code-block previews.
    pub fn restricted_style(&self) -> MarkdownStyle {
        self.style()
    }
}
