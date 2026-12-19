//! Find a frame (`renderer/design/frame-search.ts` + `renderer/design/item-names.ts`, S192/S212).
//!
//! Lists every non-line, non-hidden frame across every page (active page first, each page in
//! reading order) and delegates folding, NFD diacritic stripping, matching, and ranking to
//! `aiden_shared::text_match`.

use aiden_core::utf16_prefix;
use aiden_design_core::arrange::{ArrangeLayout, reading_order};
use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind, is_design_line};
use aiden_shared::text_match::rank_matches;

pub use aiden_shared::text_match::MatchRange;

pub use crate::canvas_core::item_names::{design_item_name, design_kind_name};

/// The maximum number of rows [`search_frames`] returns.
pub const FRAME_SEARCH_LIMIT: usize = 50;

/// Maximum UTF-16 code units of note/text/shape body included in search keywords.
const WORDS_CHARS: usize = 200;

/// One searchable frame row produced by [`frame_search_items`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameSearchItem {
    /// Frame id.
    pub frame_id: String,
    /// Owning page id.
    pub page_id: String,
    /// Owning page name.
    pub page_name: String,
    /// Primary display title.
    pub title: String,
    /// Second line: `"{page_name} · {detail}"` for other pages, else `"{detail}"`.
    pub detail: String,
    /// Additional searchable keywords (never highlighted).
    pub keywords: Vec<String>,
}

/// Ranked search result returned by [`search_frames`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameSearchMatch {
    /// Matched frame row.
    pub item: FrameSearchItem,
    /// Highlight ranges within `item.title` in UTF-16 code units (empty when matched only by
    /// keyword or empty query).
    pub ranges: Vec<MatchRange>,
}

fn basename(path: &str) -> &str {
    match path.rfind('/') {
        Some(idx) if idx + 1 < path.len() => &path[idx + 1..],
        _ => path,
    }
}

fn describe_frame(frame: &DesignFrame) -> String {
    if frame.kind == DesignFrameKind::App
        && let Some(route) = frame.route.as_deref()
        && !route.is_empty()
    {
        return route.to_owned();
    }
    if frame.kind == DesignFrameKind::Component
        && let Some(component_file) = frame.component_file.as_deref()
        && !component_file.is_empty()
    {
        return basename(component_file).to_owned();
    }
    if let Some(path) = frame.path.as_deref()
        && !path.is_empty()
    {
        return basename(path).to_owned();
    }
    design_kind_name(frame).to_owned()
}

fn keywords_of(frame: &DesignFrame) -> Vec<String> {
    let mut words = Vec::new();
    if let Some(label) = frame.label.as_deref().filter(|s| !s.is_empty()) {
        words.push(label.to_owned());
    }
    if let Some(route) = frame.route.as_deref().filter(|s| !s.is_empty()) {
        words.push(route.to_owned());
    }
    if let Some(component_file) = frame.component_file.as_deref().filter(|s| !s.is_empty()) {
        words.push(component_file.to_owned());
        words.push(basename(component_file).to_owned());
    }
    if let Some(export_name) = frame.export_name.as_deref().filter(|s| !s.is_empty()) {
        words.push(export_name.to_owned());
    }
    if let Some(path) = frame.path.as_deref().filter(|s| !s.is_empty()) {
        words.push(path.to_owned());
        words.push(basename(path).to_owned());
    }
    if matches!(frame.kind, DesignFrameKind::Note | DesignFrameKind::Text | DesignFrameKind::Shape)
        && let Some(body) = frame.text.as_deref().filter(|s| !s.is_empty())
    {
        words.push(utf16_prefix(body, WORDS_CHARS).to_owned());
    }
    words
}

/// Converts char-index match ranges returned by `aiden_shared::text_match` into UTF-16 code-unit
/// ranges matching JavaScript string indexing.
fn char_ranges_to_utf16(text: &str, ranges: Vec<MatchRange>) -> Vec<MatchRange> {
    if ranges.is_empty() || text.is_ascii() {
        return ranges;
    }
    let mut offsets = Vec::with_capacity(text.chars().count() + 1);
    let mut u16_pos = 0usize;
    for ch in text.chars() {
        offsets.push(u16_pos);
        u16_pos += ch.len_utf16();
    }
    offsets.push(u16_pos);
    let last = *offsets.last().unwrap_or(&0);
    ranges
        .into_iter()
        .map(|r| {
            let start = offsets.get(r.start).copied().unwrap_or(last);
            let end = offsets.get(r.end).copied().unwrap_or(last);
            start..end
        })
        .collect()
}

/// Every non-line, non-hidden frame across all pages: active page first, then remaining pages in
/// page order, each page ordered in row reading order.
#[must_use]
pub fn frame_search_items(doc: &DesignCanvas, page_id: &str) -> Vec<FrameSearchItem> {
    let pages: Vec<_> = doc
        .pages
        .iter()
        .filter(|page| page.id == page_id)
        .chain(doc.pages.iter().filter(|page| page.id != page_id))
        .collect();

    let mut items = Vec::new();
    for page in pages {
        let frames: Vec<DesignFrame> = doc
            .frames
            .iter()
            .filter(|frame| frame.page_id == page.id && frame.hidden != Some(true) && !is_design_line(frame.kind))
            .cloned()
            .collect();
        let ordered = reading_order(&frames, ArrangeLayout::Row, |f| (f.x, f.y, f.w, f.h));
        for frame in ordered {
            let desc = describe_frame(&frame);
            let detail = if page.id == page_id { desc } else { format!("{} · {desc}", page.name) };
            items.push(FrameSearchItem {
                frame_id: frame.id.clone(),
                page_id: page.id.clone(),
                page_name: page.name.clone(),
                title: design_item_name(&frame),
                detail,
                keywords: keywords_of(&frame),
            });
        }
    }
    items
}

/// Returns the best matching frames, capped at [`FRAME_SEARCH_LIMIT`].
/// An empty query lists the first 50 items in input order with empty highlight ranges.
#[must_use]
pub fn search_frames(items: &[FrameSearchItem], query: &str) -> Vec<FrameSearchMatch> {
    rank_matches(items, query, |item| (item.title.clone(), item.keywords.clone()))
        .into_iter()
        .take(FRAME_SEARCH_LIMIT)
        .map(|(item, ranges)| FrameSearchMatch {
            item: item.clone(),
            ranges: char_ranges_to_utf16(&item.title, ranges),
        })
        .collect()
}
