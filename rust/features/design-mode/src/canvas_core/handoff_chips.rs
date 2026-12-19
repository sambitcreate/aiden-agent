//! One-click "Implement & open PR" handoff composer chips (`renderer/design/handoff-chips.ts`, H8).

use std::sync::atomic::{AtomicU64, Ordering};

use aiden_design_core::app_frame::{app_route_from_str, is_app_root};
use aiden_design_core::element_chips::{
    ChipFrameKind, DesignChip, DesignHandoffChip, DesignHandoffChipLimits, DesignHandoffComment, HandoffCommentState,
    HandoffReadyState, design_chip_label, design_chip_labels,
};
use aiden_design_core::page_text::page_text_str;
use aiden_design_core::ready_for_dev::{
    ReadyForDevContext, ReadyForDevStatus, can_mark_ready_for_dev, parse_iso_timestamp_ms, ready_for_dev_status,
};
use aiden_design_core::schema::{
    DesignCanvas, DesignColorScheme, DesignComment, DesignCommentState, DesignFrame, DesignFrameKind, styles_frame_on,
};

use crate::canvas_core::element_chip_store::{AddChipOutcome, CHIP_STORE_FULL_MESSAGE, ElementChipStore};

static NEXT_HANDOFF_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_handoff_id() -> String {
    let n = NEXT_HANDOFF_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("handoff-{n}")
}

/// Outcome of [`add_handoff_chip`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffChipOutcome {
    /// Added to the composer.
    Added,
    /// Replaced an existing handoff chip for the same frame in place.
    Replaced,
    /// Refused at the 8-chip cap for a new frame.
    Full,
    /// Dropped because a clear or workspace move overtook the ticket.
    Stale,
    /// Frame missing, ineligible kind, or missing valid location metadata.
    NotFound,
}

fn label_in_row(store: &ElementChipStore, chat_id: &str, chip: &DesignChip) -> String {
    let chips = store.peek(chat_id).map(|p| p.chips).unwrap_or_default();
    if let Some(index) = chips.iter().position(|entry| entry.id() == chip.id()) {
        let labels = design_chip_labels(&chips);
        if let Some(label) = labels.get(index) {
            return label.clone();
        }
    }
    design_chip_label(chip)
}

fn unresolved_comments_for(doc: &DesignCanvas, frame_id: &str, chat_id: &str) -> Vec<DesignHandoffComment> {
    let mut entries: Vec<&DesignComment> = doc
        .comments
        .iter()
        .filter(|c| {
            c.frame_id.as_deref() == Some(frame_id)
                && c.chat_id.as_deref() == Some(chat_id)
                && c.state != DesignCommentState::Resolved
        })
        .collect();
    entries.sort_by(|a, b| {
        let ta = parse_iso_timestamp_ms(&a.created_at).unwrap_or(f64::NAN);
        let tb = parse_iso_timestamp_ms(&b.created_at).unwrap_or(f64::NAN);
        tb.total_cmp(&ta)
    });
    entries
        .into_iter()
        .take(DesignHandoffChipLimits::COMMENTS)
        .map(|comment| DesignHandoffComment {
            comment_id: comment.id.clone(),
            state: if comment.state == DesignCommentState::Sent {
                HandoffCommentState::Sent
            } else {
                HandoffCommentState::Open
            },
            note: page_text_str(&comment.note, DesignHandoffChipLimits::COMMENT_NOTE),
            selector: comment.anchor.as_ref().map(|a| a.selector.clone()).filter(|s| !s.is_empty()),
            source: comment.anchor.as_ref().and_then(|a| a.source_path.clone()).filter(|s| !s.is_empty()),
        })
        .collect()
}

struct HandoffLocation {
    frame_kind: ChipFrameKind,
    app_root: Option<String>,
    route: Option<String>,
    component_file: Option<String>,
    export_name: Option<String>,
    file: Option<String>,
}

fn handoff_location_of(frame: &DesignFrame) -> Option<HandoffLocation> {
    match frame.kind {
        DesignFrameKind::App => {
            let app_root = frame.app_root.as_deref().unwrap_or(".");
            if !is_app_root(app_root) {
                return None;
            }
            let route = frame.route.as_deref().and_then(app_route_from_str)?;
            Some(HandoffLocation {
                frame_kind: ChipFrameKind::App,
                app_root: Some(app_root.to_owned()),
                route: Some(route),
                component_file: None,
                export_name: None,
                file: None,
            })
        }
        DesignFrameKind::Component => {
            let app_root = frame.app_root.as_deref().unwrap_or(".");
            let component_file = frame.component_file.as_deref().filter(|s| !s.is_empty())?;
            let export_name = frame.export_name.as_deref().filter(|s| !s.is_empty())?;
            if !is_app_root(app_root) {
                return None;
            }
            Some(HandoffLocation {
                frame_kind: ChipFrameKind::Component,
                app_root: Some(app_root.to_owned()),
                route: None,
                component_file: Some(component_file.to_owned()),
                export_name: Some(export_name.to_owned()),
                file: None,
            })
        }
        DesignFrameKind::File => {
            let path = frame.path.as_deref().filter(|s| !s.is_empty())?;
            Some(HandoffLocation {
                frame_kind: ChipFrameKind::File,
                app_root: None,
                route: None,
                component_file: None,
                export_name: None,
                file: Some(path.to_owned()),
            })
        }
        _ => None,
    }
}

/// Adds or refreshes an "Implement & open PR" handoff chip for `frame_id` (`addHandoffChip`, H8).
#[allow(clippy::too_many_arguments, reason = "mirrors TS addHandoffChip parameters")]
pub fn add_handoff_chip(
    store: &ElementChipStore,
    chat_id: &str,
    workspace_id: &str,
    doc: &DesignCanvas,
    frame_id: &str,
    last_saved_at_ms: Option<f64>,
    announce: &mut dyn FnMut(&str),
    toast_info: &mut dyn FnMut(&str),
) -> HandoffChipOutcome {
    let ticket = store.ticket(chat_id);
    let Some(frame) = doc.frames.iter().find(|entry| entry.id == frame_id) else {
        return HandoffChipOutcome::NotFound;
    };
    if !can_mark_ready_for_dev(frame.kind) {
        return HandoffChipOutcome::NotFound;
    }
    let Some(location) = handoff_location_of(frame) else {
        return HandoffChipOutcome::NotFound;
    };

    let unresolved_count = doc
        .comments
        .iter()
        .filter(|c| {
            c.frame_id.as_deref() == Some(frame.id.as_str())
                && c.chat_id.as_deref() == Some(chat_id)
                && c.state != DesignCommentState::Resolved
        })
        .count();
    let comments = unresolved_comments_for(doc, &frame.id, chat_id);
    let status = ready_for_dev_status(frame, ReadyForDevContext { last_saved_at_ms, open_comments: unresolved_count });

    let app_root_for_styles = match frame.kind {
        DesignFrameKind::App | DesignFrameKind::Component => Some(frame.app_root.as_deref().unwrap_or(".")),
        _ => None,
    };
    let has_styles_frame = app_root_for_styles.is_some_and(|root| styles_frame_on(doc, &frame.page_id, root).is_some());

    let look = match frame.kind {
        DesignFrameKind::File => {
            if frame.dark == Some(true) {
                DesignColorScheme::Dark
            } else {
                DesignColorScheme::Light
            }
        }
        _ => {
            if frame.color_scheme == Some(DesignColorScheme::Dark) {
                DesignColorScheme::Dark
            } else {
                DesignColorScheme::Light
            }
        }
    };

    let (ready_state, marked_at, marked_by, stale_reasons) = match status {
        ReadyForDevStatus::None => (HandoffReadyState::Draft, None, None, None),
        ReadyForDevStatus::Ready { marked_at, marked_by } => {
            (HandoffReadyState::Ready, Some(marked_at), Some(marked_by), None)
        }
        ReadyForDevStatus::Stale { marked_at, marked_by, reasons } => {
            (HandoffReadyState::Stale, Some(marked_at), Some(marked_by), (!reasons.is_empty()).then_some(reasons))
        }
    };

    let chip = DesignChip::Handoff(DesignHandoffChip {
        id: next_handoff_id(),
        frame_id: frame.id.clone(),
        frame_title: frame.title.clone(),
        frame_kind: location.frame_kind,
        app_root: location.app_root,
        route: location.route,
        component_file: location.component_file,
        export_name: location.export_name,
        file: location.file,
        viewport: frame.viewport,
        design_width: if frame.kind == DesignFrameKind::File { frame.design_width } else { None },
        look,
        ready_state,
        marked_at,
        marked_by,
        stale_reasons,
        has_styles_frame: has_styles_frame.then_some(true),
        unresolved_comments: (unresolved_count > 0).then_some(unresolved_count),
        comments: (!comments.is_empty()).then_some(comments),
    });

    let added = store.add(chat_id, workspace_id, chip.clone(), None, Some(ticket));
    match added {
        AddChipOutcome::Stale => HandoffChipOutcome::Stale,
        AddChipOutcome::Full => {
            announce(CHIP_STORE_FULL_MESSAGE);
            toast_info(CHIP_STORE_FULL_MESSAGE);
            HandoffChipOutcome::Full
        }
        AddChipOutcome::Added => {
            let label = label_in_row(store, chat_id, &chip);
            announce(&format!("Added {label} to your message"));
            HandoffChipOutcome::Added
        }
        AddChipOutcome::Replaced | AddChipOutcome::Already => {
            let label = label_in_row(store, chat_id, &chip);
            announce(&format!("Updated {label} in your message"));
            HandoffChipOutcome::Replaced
        }
    }
}
