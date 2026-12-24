//! `rune_kit::Markdown` styled from tokens, code frame, highlighter, math policy and images.
//!
//! Tier 3 Rune foundation crate (docs/plans/rust-rune-port/transcript.md, sections 2.3–2.4):
//! - [`theme`]: `MARKDOWN_CLASSNAME` and the `.hljs-*` colours as a `MarkdownStyle`;
//! - [`highlight`]: `syntax-highlight.ts` (labels, grammars, hljs token mapping);
//! - [`code_block`]: the fence header (label, Preview, Copy) and `svgPreviewSource`;
//! - [`images`]: image consent splitting;
//! - [`chat`]: the chat document builder the transcript renders.
//!
//! Math: [`math::MathTypesetter`] typesets `$…$` and `$$…$$` through [`ChatMarkdown::math`]; a
//! document without one shows formulas as typed.

#![forbid(unsafe_code)]

pub mod chat;
pub mod code_block;
pub mod highlight;
pub mod images;
mod margins;
pub mod math;
pub mod mermaid;
pub mod strings;
pub mod syntax_pool;
pub mod theme;

pub use chat::{ChatMarkdown, ImageView, MarkdownEvent};
pub use code_block::SvgDrawing;
pub use highlight::{AidenSyntaxPool, PackedSpan, UpdateKind};
pub use theme::{MarkdownTheme, SyntaxColors};
