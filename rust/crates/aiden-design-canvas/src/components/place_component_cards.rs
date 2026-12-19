//! Shared multi-card component grid placement
//! (`main/services/design-canvas/components/place-component-cards.ts`).

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::component_frame::component_frame_box;
use aiden_design_core::connectors::DesignBox;
use aiden_design_core::placement::{PlaceFrameInput, PlaceFrameResult, place_frame, refit_groups};
use aiden_design_core::schema::{DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind};

use super::common::clip_chars;

const GRID_GAP: f64 = 32.0;
const MAX_COLS: usize = 4;

/// Specification of one component card to place in the grid.
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentGridCardSpec {
    /// Owning app root.
    pub app_root: String,
    /// App-relative `*.canvas.{tsx,jsx}` path.
    pub component_file: String,
    /// Uppercase named export.
    pub export_name: String,
    /// Display title.
    pub title: String,
    /// Initial card viewport.
    pub viewport: AppViewport,
    /// Initial card scale.
    pub scale: f64,
}

/// Input options for [`place_component_card_grid`].
pub struct PlaceComponentCardGridInput<'a> {
    /// Component cards to place.
    pub cards: &'a [ComponentGridCardSpec],
    /// Target page id.
    pub page_id: &'a str,
    /// Visible canvas viewport box.
    pub view: DesignBox,
    /// Frame author.
    pub created_by: DesignAuthor,
    /// Optional wrapping group title (used when `cards.len() > 1` and `room >= 3`).
    pub group_title: Option<&'a str>,
}

/// Result of [`place_component_card_grid`].
#[derive(Debug, Clone, PartialEq)]
#[expect(clippy::large_enum_variant, reason = "transient return enum unpacked immediately by caller")]
pub enum PlaceComponentCardGridResult {
    /// Placement succeeded (possibly truncated by canvas/page frame limits).
    Placed {
        /// Updated canvas document.
        doc: DesignCanvas,
        /// Newly placed component card ids.
        placed_ids: Vec<String>,
        /// Optional wrapping group id.
        group_id: Option<String>,
        /// True when `frames` or `framesPerPage` stopped placement before all requested cards fit.
        truncated: bool,
    },
    /// Zero frame slots remained on the canvas or page.
    Full,
}

fn count_frames_on_page(doc: &DesignCanvas, page_id: &str) -> usize {
    doc.frames.iter().filter(|f| f.page_id == page_id).count()
}

/// Places one or more component cards in a 4-column grid (wrapped in a group
/// when `group_title` is given and at least 2 cards fit alongside the group).
/// Strictly enforces both `frames` and `frames_per_page` limits and reports
/// `truncated: true` if any requested card could not fit.
pub fn place_component_card_grid(
    doc: &DesignCanvas,
    input: PlaceComponentCardGridInput<'_>,
    mut new_id: impl FnMut() -> String,
) -> PlaceComponentCardGridResult {
    if input.cards.is_empty() {
        return PlaceComponentCardGridResult::Placed {
            doc: doc.clone(),
            placed_ids: Vec::new(),
            group_id: None,
            truncated: false,
        };
    }

    let total_room = DesignCanvasLimits::FRAMES.saturating_sub(doc.frames.len());
    let page_room = DesignCanvasLimits::FRAMES_PER_PAGE.saturating_sub(count_frames_on_page(doc, input.page_id));
    let room = total_room.min(page_room);
    if room == 0 {
        return PlaceComponentCardGridResult::Full;
    }

    let wants_group = input.group_title.is_some() && input.cards.len() > 1 && room >= 3;
    let card_budget = if wants_group { room - 1 } else { room };
    let cards_to_place = &input.cards[..input.cards.len().min(card_budget)];
    let mut truncated = cards_to_place.len() < input.cards.len();

    let mut max_w: f64 = 0.0;
    let mut max_h: f64 = 0.0;
    for card in cards_to_place {
        let (bw, bh) = component_frame_box(card.viewport, card.scale);
        let (bwf, bhf) = (bw as f64, bh as f64);
        if bwf > max_w {
            max_w = bwf;
        }
        if bhf > max_h {
            max_h = bhf;
        }
    }

    let cols = if cards_to_place.len() > MAX_COLS { MAX_COLS } else { cards_to_place.len().max(1) };
    let mut next_doc = doc.clone();
    let mut group_id: Option<String> = None;
    let mut anchor_x: f64 = 0.0;
    let mut anchor_y: f64 = 0.0;

    if let Some(raw_group_title) = input.group_title
        && wants_group
    {
        let rows = cards_to_place.len().div_ceil(cols);
        let group_w = cols as f64 * max_w + cols.saturating_sub(1) as f64 * GRID_GAP + 64.0;
        let group_h = rows as f64 * max_h + rows.saturating_sub(1) as f64 * GRID_GAP + 80.0;
        let mut group_frame = DesignFrame::new(
            "",
            DesignFrameKind::Group,
            clip_chars(raw_group_title, DesignCanvasLimits::TITLE_CHARS),
            input.page_id,
        );
        group_frame.w = group_w;
        group_frame.h = group_h;
        group_frame.created_by = input.created_by;
        match place_frame(&next_doc, PlaceFrameInput { frame: group_frame, x: None, y: None }, input.view, &mut new_id)
        {
            PlaceFrameResult::Limit => return PlaceComponentCardGridResult::Full,
            PlaceFrameResult::Placed { doc: updated, id } => {
                if let Some(gf) = updated.frames.iter().find(|f| f.id == id) {
                    anchor_x = gf.x + 32.0;
                    anchor_y = gf.y + 48.0;
                }
                next_doc = updated;
                group_id = Some(id);
            }
        }
    }

    let mut placed_ids: Vec<String> = Vec::with_capacity(cards_to_place.len());
    for (idx, card) in cards_to_place.iter().enumerate() {
        let (bw, bh) = component_frame_box(card.viewport, card.scale);
        let title = clip_chars(&card.title, DesignCanvasLimits::TITLE_CHARS).to_owned();

        if idx == 0 && group_id.is_none() {
            let mut frame = DesignFrame::new("", DesignFrameKind::Component, title, input.page_id);
            frame.app_root = Some(card.app_root.clone());
            frame.component_file = Some(card.component_file.clone());
            frame.export_name = Some(card.export_name.clone());
            frame.viewport = Some(card.viewport);
            frame.scale = Some(card.scale);
            frame.created_by = input.created_by;
            frame.w = bw as f64;
            frame.h = bh as f64;
            match place_frame(&next_doc, PlaceFrameInput { frame, x: None, y: None }, input.view, &mut new_id) {
                PlaceFrameResult::Limit => {
                    if placed_ids.is_empty() {
                        return PlaceComponentCardGridResult::Full;
                    }
                    truncated = true;
                    break;
                }
                PlaceFrameResult::Placed { doc: updated, id } => {
                    if let Some(first) = updated.frames.iter().find(|f| f.id == id) {
                        anchor_x = first.x;
                        anchor_y = first.y;
                    }
                    next_doc = updated;
                    placed_ids.push(id);
                }
            }
            continue;
        }

        if next_doc.frames.len() >= DesignCanvasLimits::FRAMES
            || count_frames_on_page(&next_doc, input.page_id) >= DesignCanvasLimits::FRAMES_PER_PAGE
        {
            truncated = true;
            break;
        }

        let col = idx % cols;
        let row = idx / cols;
        let id = new_id();
        let mut frame = DesignFrame::new(id.clone(), DesignFrameKind::Component, title, input.page_id);
        frame.app_root = Some(card.app_root.clone());
        frame.component_file = Some(card.component_file.clone());
        frame.export_name = Some(card.export_name.clone());
        frame.viewport = Some(card.viewport);
        frame.scale = Some(card.scale);
        frame.group_id = group_id.clone();
        frame.created_by = input.created_by;
        frame.x = anchor_x + col as f64 * (max_w + GRID_GAP);
        frame.y = anchor_y + row as f64 * (max_h + GRID_GAP);
        frame.w = bw as f64;
        frame.h = bh as f64;
        next_doc.frames.push(frame);
        placed_ids.push(id);
    }

    if placed_ids.is_empty() {
        return PlaceComponentCardGridResult::Full;
    }
    if let Some(ref gid) = group_id {
        next_doc = refit_groups(&next_doc, [Some(gid.as_str())]);
    }
    PlaceComponentCardGridResult::Placed { doc: next_doc, placed_ids, group_id, truncated }
}
