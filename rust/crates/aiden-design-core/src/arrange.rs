//! Laying frames out in a row, column or grid (`renderer/shared/design-canvas/arrange.ts`).

use std::collections::HashSet;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::connectors::{DesignPoint, sync_connectors, translate_connector};
use crate::placement::{DESIGN_FRAME_GAP, clamp_coord, fit_group_to_members};
use crate::schema::{DesignCanvas, DesignFrame, DesignFrameKind, is_design_container, is_design_line};

/// Arrangement layout mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArrangeLayout {
    /// Single horizontal row.
    Row,
    /// Single vertical column.
    Column,
    /// Multi-column grid.
    Grid,
}

/// Cross-axis alignment inside a row/column/grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArrangeAlign {
    /// Align to start edge.
    Start,
    /// Center on cross axis.
    Center,
    /// Align to end edge.
    End,
}

/// Default gaps and grid threshold for `canvas_arrange` and Tidy up.
pub struct ArrangeDefaults;

impl ArrangeDefaults {
    /// Horizontal gap between columns.
    pub const GAP: f64 = DESIGN_FRAME_GAP;
    /// Vertical gap between rows.
    pub const ROW_GAP: f64 = 80.0;
    /// Switch from row to grid above this count.
    pub const GRID_ABOVE: usize = 4;
}

/// A grid above 4 frames, else a row.
pub fn default_arrange_layout(count: usize) -> ArrangeLayout {
    if count > ArrangeDefaults::GRID_ABOVE { ArrangeLayout::Grid } else { ArrangeLayout::Row }
}

/// Moves a frame by `(dx, dy)`; a group or artboard takes its members along, except those in `skip`.
pub fn translate_frames(
    frames: &[DesignFrame],
    id: &str,
    dx: f64,
    dy: f64,
    skip: &HashSet<String>,
) -> Vec<DesignFrame> {
    if dx == 0.0 && dy == 0.0 {
        return frames.to_vec();
    }
    let container = frames.iter().find(|f| f.id == id).is_some_and(|f| is_design_container(f.kind));
    frames
        .iter()
        .map(|entry| {
            if entry.id == id || (container && entry.group_id.as_deref() == Some(id) && !skip.contains(&entry.id)) {
                if entry.kind == DesignFrameKind::Connector {
                    translate_connector(entry, dx, dy)
                } else {
                    let mut next = entry.clone();
                    next.x = clamp_coord(entry.x + dx);
                    next.y = clamp_coord(entry.y + dy);
                    next
                }
            } else {
                entry.clone()
            }
        })
        .collect()
}

/// Options for `layout_boxes`.
#[derive(Debug, Clone, Copy)]
pub struct LayoutBoxesOptions {
    /// Row, column, or grid.
    pub layout: ArrangeLayout,
    /// Column count for grids.
    pub columns: usize,
    /// Column gap.
    pub gap: f64,
    /// Row gap.
    pub row_gap: f64,
    /// Cross-axis alignment.
    pub align: ArrangeAlign,
    /// Top-left anchor point.
    pub anchor: DesignPoint,
}

/// Where each box `(w, h)` goes in a row, column or grid laid from `anchor`.
pub fn layout_boxes(boxes: &[(f64, f64)], options: LayoutBoxesOptions) -> Vec<DesignPoint> {
    if boxes.is_empty() {
        return Vec::new();
    }
    let offset = |space: f64, size: f64| -> f64 {
        match options.align {
            ArrangeAlign::Center => (space - size) / 2.0,
            ArrangeAlign::End => space - size,
            ArrangeAlign::Start => 0.0,
        }
    };
    if options.layout == ArrangeLayout::Column {
        let widest = boxes.iter().map(|&(w, _)| w).fold(f64::NEG_INFINITY, f64::max);
        let mut y = options.anchor.y;
        return boxes
            .iter()
            .map(|&(w, h)| {
                let at = DesignPoint { x: options.anchor.x + offset(widest, w), y };
                y += h + options.row_gap;
                at
            })
            .collect();
    }
    let columns =
        if options.layout == ArrangeLayout::Row { boxes.len() } else { options.columns.min(boxes.len()).max(1) };
    let mut column_widths = vec![0.0_f64; columns];
    let rows_count = boxes.len().div_ceil(columns);
    let mut row_heights = vec![0.0_f64; rows_count];
    for (index, &(w, h)) in boxes.iter().enumerate() {
        let col = index % columns;
        let row = index / columns;
        column_widths[col] = column_widths[col].max(w);
        row_heights[row] = row_heights[row].max(h);
    }
    boxes
        .iter()
        .enumerate()
        .map(|(index, &(_, h))| {
            let col = index % columns;
            let row = index / columns;
            let x = options.anchor.x + column_widths[..col].iter().map(|w| w + options.gap).sum::<f64>();
            let y = options.anchor.y + row_heights[..row].iter().map(|rh| rh + options.row_gap).sum::<f64>();
            DesignPoint { x, y: y + offset(row_heights[row], h) }
        })
        .collect()
}

/// The order a person reads frames in where they sit now.
pub fn reading_order<T: Clone>(
    frames: &[T],
    layout: ArrangeLayout,
    box_of: impl Fn(&T) -> (f64, f64, f64, f64),
) -> Vec<T> {
    let across = layout == ArrangeLayout::Column;
    let start = |f: &T| -> f64 {
        let (x, y, _, _) = box_of(f);
        if across { x } else { y }
    };
    let size = |f: &T| -> f64 {
        let (_, _, w, h) = box_of(f);
        if across { w } else { h }
    };
    let along = |f: &T| -> f64 {
        let (x, y, _, _) = box_of(f);
        if across { y } else { x }
    };

    let mut sorted = frames.to_vec();
    sorted.sort_by(|a, b| start(a).total_cmp(&start(b)).then_with(|| along(a).total_cmp(&along(b))));

    let mut bands: Vec<(f64, Vec<T>)> = Vec::new();
    for frame in sorted {
        let s = start(&frame);
        let mid = s + size(&frame) / 2.0;
        if let Some(last) = bands.last_mut()
            && s < last.0
        {
            last.0 = last.0.min(mid);
            last.1.push(frame);
        } else {
            bands.push((mid, vec![frame]));
        }
    }

    let mut out = Vec::with_capacity(frames.len());
    for (_, mut members) in bands {
        members.sort_by(|a, b| along(a).total_cmp(&along(b)));
        out.extend(members);
    }
    out
}

/// Result of `tidy_up`.
#[derive(Debug, Clone, PartialEq)]
pub struct TidyUpResult {
    /// Updated canvas document.
    pub doc: DesignCanvas,
    /// Number of frames moved.
    pub moved: usize,
    /// Number of candidate frames skipped because they (or a member) were locked.
    pub locked: usize,
}

/// Tidy up: lays out selected frames (or top-level frames on `page_id` when selection is empty).
pub fn tidy_up(doc: &DesignCanvas, page_id: &str, selection: &[&str]) -> TidyUpResult {
    let on_page: Vec<&DesignFrame> = doc
        .frames
        .iter()
        .filter(|f| f.page_id == page_id && f.hidden != Some(true) && !is_design_line(f.kind))
        .collect();
    let selected: HashSet<&str> = selection.iter().copied().collect();
    let candidates: Vec<&DesignFrame> = if !selected.is_empty() {
        on_page
            .iter()
            .copied()
            .filter(|f| {
                selected.contains(f.id.as_str()) && !f.group_id.as_deref().is_some_and(|gid| selected.contains(gid))
            })
            .collect()
    } else {
        on_page.iter().copied().filter(|f| f.group_id.is_none()).collect()
    };

    let holds_locked = |container: &DesignFrame| -> bool {
        is_design_container(container.kind)
            && doc.frames.iter().any(|entry| {
                entry.group_id.as_deref() == Some(container.id.as_str())
                    && entry.page_id == container.page_id
                    && entry.locked == Some(true)
            })
    };
    let stays = |frame: &DesignFrame| frame.locked == Some(true) || holds_locked(frame);
    let locked = candidates.iter().filter(|f| stays(f)).count();

    let mut sets: IndexMap<String, Vec<DesignFrame>> = IndexMap::new();
    for frame in &candidates {
        if stays(frame) {
            continue;
        }
        let key = frame.group_id.clone().unwrap_or_default();
        sets.entry(key).or_default().push((*frame).clone());
    }

    let skip: HashSet<String> = candidates.iter().map(|f| f.id.clone()).collect();
    let mut frames = doc.frames.clone();
    let mut moved = 0usize;
    let mut refit: Vec<String> = Vec::new();

    for (parent, members) in sets {
        if members.len() < 2 {
            continue;
        }
        let layout = default_arrange_layout(members.len());
        let ordered = reading_order(&members, layout, |f| (f.x, f.y, f.w, f.h));
        let anchor = DesignPoint {
            x: ordered.iter().map(|f| f.x).fold(f64::INFINITY, f64::min),
            y: ordered.iter().map(|f| f.y).fold(f64::INFINITY, f64::min),
        };
        let columns = (ordered.len() as f64).sqrt().ceil() as usize;
        let sizes: Vec<(f64, f64)> = ordered.iter().map(|f| (f.w, f.h)).collect();
        let spots = layout_boxes(
            &sizes,
            LayoutBoxesOptions {
                layout,
                columns,
                gap: ArrangeDefaults::GAP,
                row_gap: ArrangeDefaults::ROW_GAP,
                align: ArrangeAlign::Start,
                anchor,
            },
        );
        let mut set_moved = 0usize;
        for (frame, spot) in ordered.iter().zip(spots.iter()) {
            let dx = clamp_coord(spot.x) - frame.x;
            let dy = clamp_coord(spot.y) - frame.y;
            if dx == 0.0 && dy == 0.0 {
                continue;
            }
            set_moved += 1;
            frames = translate_frames(&frames, &frame.id, dx, dy, &skip);
        }
        moved += set_moved;
        if set_moved > 0 && !parent.is_empty() {
            refit.push(parent);
        }
    }

    if moved == 0 {
        return TidyUpResult { doc: doc.clone(), moved: 0, locked };
    }

    let mut updated = doc.clone();
    updated.frames = frames;
    let mut next = sync_connectors(&updated);
    for id in refit {
        if let Some(container) = next.frames.iter().find(|f| f.id == id)
            && container.kind == DesignFrameKind::Group
            && container.locked != Some(true)
        {
            next = fit_group_to_members(&next, &id);
        }
    }
    TidyUpResult { doc: next, moved, locked }
}
