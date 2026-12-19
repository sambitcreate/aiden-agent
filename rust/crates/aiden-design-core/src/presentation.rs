//! The order Present walks through a page (`renderer/shared/design-canvas/presentation.ts`).

use crate::schema::{DesignFrame, is_design_line};

/// The ids of the frames Present shows, in the order it shows them.
pub fn presentation_order(frames: &[DesignFrame]) -> Vec<String> {
    let mut by_top: Vec<&DesignFrame> =
        frames.iter().filter(|f| f.group_id.is_none() && f.hidden != Some(true) && !is_design_line(f.kind)).collect();
    by_top.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));

    let mut rows: Vec<Vec<&DesignFrame>> = Vec::new();
    let mut row: Vec<&DesignFrame> = Vec::new();
    let mut row_bottom = f64::NEG_INFINITY;
    for frame in by_top {
        let row_middle = row.first().map_or(f64::NEG_INFINITY, |first| (first.y + row_bottom) / 2.0);
        if !row.is_empty() && frame.y >= row_middle {
            rows.push(row);
            row = Vec::new();
            row_bottom = f64::NEG_INFINITY;
        }
        row.push(frame);
        row_bottom = row_bottom.max(frame.y + frame.h);
    }
    if !row.is_empty() {
        rows.push(row);
    }

    let mut ids = Vec::new();
    for mut entries in rows {
        entries.sort_by(|a, b| a.x.total_cmp(&b.x));
        for frame in entries {
            ids.push(frame.id.clone());
        }
    }
    ids
}
