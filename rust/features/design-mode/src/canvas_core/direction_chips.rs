//! Direction & Adopt composer chip builders (`renderer/design/direction-chips.ts`, S244, S250).

use std::sync::atomic::{AtomicU64, Ordering};

use aiden_design_core::app_directions::direction_of;
use aiden_design_core::app_frame::{app_route_from_str, is_app_root};
use aiden_design_core::app_variants::variant_root_of;
use aiden_design_core::element_chips::{
    AdoptChipDirection, AdoptChipOriginal, DesignAdoptChip, DesignChip, DesignDirectionsChip, design_chip_label,
    design_chip_labels,
};
use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind};

use crate::canvas_core::element_chip_store::{AddChipOutcome, CHIP_STORE_FULL_MESSAGE, ElementChipStore};

static NEXT_CHIP_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_chip_id(prefix: &str) -> String {
    let n = NEXT_CHIP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{n}")
}

/// Refusal codes from main's Adopt plan (`DesignAdoptRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignAdoptRefusal {
    /// Direction uses relative imports that cannot be rewritten safely.
    RelativeImports,
    /// Dynamic route segment.
    Dynamic,
    /// Layout file conflict.
    Layout,
    /// Special framework files (loading/error/etc.).
    SpecialFiles,
}

impl DesignAdoptRefusal {
    /// Wire string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RelativeImports => "relative-imports",
            Self::Dynamic => "dynamic",
            Self::Layout => "layout",
            Self::SpecialFiles => "special-files",
        }
    }
}

/// Outcome of [`add_explore_chip`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExploreChipOutcome {
    /// Added to the composer.
    Added,
    /// Already present for this app root and page path.
    Already,
    /// Refused at the 8-chip cap.
    Full,
    /// Dropped because a clear or workspace move overtook the ticket.
    Stale,
    /// Frame missing, not a live app frame, or has an invalid app root or route.
    NotFound,
}

/// Outcome of [`add_adopt_chip`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdoptChipOutcome {
    /// Added to the composer.
    Added,
    /// Replaced an earlier Adopt chip for the same set original.
    Replaced,
    /// Refused at the 8-chip cap.
    Full,
    /// Dropped because a clear or workspace move overtook the ticket.
    Stale,
    /// Frame missing, not a direction by the document, or has invalid root/route.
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

fn app_place(frame: &DesignFrame) -> Option<(String, String)> {
    if frame.kind != DesignFrameKind::App {
        return None;
    }
    let app_root = frame.app_root.as_deref().unwrap_or(".");
    if !is_app_root(app_root) {
        return None;
    }
    let route = frame.route.as_deref().and_then(app_route_from_str)?;
    Some((app_root.to_owned(), route))
}

fn announce_answer(
    store: &ElementChipStore,
    chat_id: &str,
    chip: &DesignChip,
    answer: AddChipOutcome,
    announce: &mut dyn FnMut(&str),
    toast_info: &mut dyn FnMut(&str),
) {
    if answer == AddChipOutcome::Full {
        announce(CHIP_STORE_FULL_MESSAGE);
        toast_info(CHIP_STORE_FULL_MESSAGE);
        return;
    }
    let label = label_in_row(store, chat_id, chip);
    match answer {
        AddChipOutcome::Already => announce(&format!("{label} is already in your message")),
        AddChipOutcome::Replaced => announce(&format!("Replaced the earlier Adopt chip with {label}")),
        AddChipOutcome::Added => announce(&format!("Added {label} to your message")),
        AddChipOutcome::Full | AddChipOutcome::Stale => {}
    }
}

/// Explore 3 directions (`addExploreChip`, S244): adds a directions chip for the frame's set
/// original (`variant_root_of`), taking the store ticket before reading the document.
#[allow(clippy::too_many_arguments, reason = "mirrors TS addExploreChip parameters plus a test hook")]
pub fn add_explore_chip_with_hook(
    store: &ElementChipStore,
    chat_id: &str,
    workspace_id: &str,
    doc: &DesignCanvas,
    frame_id: &str,
    announce: &mut dyn FnMut(&str),
    toast_info: &mut dyn FnMut(&str),
    mut after_ticket: Option<&mut dyn FnMut()>,
) -> ExploreChipOutcome {
    let ticket = store.ticket(chat_id);
    if let Some(hook) = after_ticket.as_mut() {
        hook();
    }
    let Some(frame) = doc.frames.iter().find(|entry| entry.id == frame_id) else {
        return ExploreChipOutcome::NotFound;
    };
    let original = variant_root_of(doc, frame);
    let Some((app_root, route)) = app_place(original) else {
        return ExploreChipOutcome::NotFound;
    };
    let chip = DesignChip::Directions(DesignDirectionsChip {
        id: next_chip_id("directions"),
        app_root,
        frame_id: original.id.clone(),
        route,
        title: original.title.clone(),
    });
    let added = store.add(chat_id, workspace_id, chip.clone(), None, Some(ticket));
    if added == AddChipOutcome::Stale {
        return ExploreChipOutcome::Stale;
    }
    // A directions chip is never a replacement: the same page again is "already".
    let answer = if added == AddChipOutcome::Replaced { AddChipOutcome::Already } else { added };
    announce_answer(store, chat_id, &chip, answer, announce, toast_info);
    match answer {
        AddChipOutcome::Added => ExploreChipOutcome::Added,
        AddChipOutcome::Already | AddChipOutcome::Replaced => ExploreChipOutcome::Already,
        AddChipOutcome::Full => ExploreChipOutcome::Full,
        AddChipOutcome::Stale => ExploreChipOutcome::Stale,
    }
}

/// Explore 3 directions (`addExploreChip`, S244).
pub fn add_explore_chip(
    store: &ElementChipStore,
    chat_id: &str,
    workspace_id: &str,
    doc: &DesignCanvas,
    frame_id: &str,
    announce: &mut dyn FnMut(&str),
    toast_info: &mut dyn FnMut(&str),
) -> ExploreChipOutcome {
    add_explore_chip_with_hook(store, chat_id, workspace_id, doc, frame_id, announce, toast_info, None)
}

/// Ask Aiden to adopt (`addAdoptChip`, S250): adds or replaces an adopt chip for a direction
/// frame carrying main's refusal code.
#[allow(clippy::too_many_arguments, reason = "mirrors TS addAdoptChip parameters")]
pub fn add_adopt_chip(
    store: &ElementChipStore,
    chat_id: &str,
    workspace_id: &str,
    doc: &DesignCanvas,
    frame_id: &str,
    reason: DesignAdoptRefusal,
    announce: &mut dyn FnMut(&str),
    toast_info: &mut dyn FnMut(&str),
) -> AdoptChipOutcome {
    let ticket = store.ticket(chat_id);
    let Some(found) = direction_of(doc, frame_id) else {
        return AdoptChipOutcome::NotFound;
    };
    let (Some(orig_place), Some(dir_place)) = (app_place(found.original), app_place(found.direction)) else {
        return AdoptChipOutcome::NotFound;
    };
    if orig_place.0 != dir_place.0 {
        return AdoptChipOutcome::NotFound;
    }
    let chip = DesignChip::Adopt(DesignAdoptChip {
        id: next_chip_id("adopt"),
        app_root: orig_place.0,
        original: AdoptChipOriginal { frame_id: found.original.id.clone(), route: orig_place.1 },
        direction: AdoptChipDirection {
            frame_id: found.direction.id.clone(),
            route: dir_place.1,
            n: i64::from(found.n),
        },
        reason: reason.as_str().to_owned(),
    });
    let added = store.add(chat_id, workspace_id, chip.clone(), None, Some(ticket));
    if added == AddChipOutcome::Stale {
        return AdoptChipOutcome::Stale;
    }
    // The same direction again replaces too, so its reason is the newest.
    let answer = if added == AddChipOutcome::Already { AddChipOutcome::Replaced } else { added };
    announce_answer(store, chat_id, &chip, answer, announce, toast_info);
    match answer {
        AddChipOutcome::Added => AdoptChipOutcome::Added,
        AddChipOutcome::Replaced | AddChipOutcome::Already => AdoptChipOutcome::Replaced,
        AddChipOutcome::Full => AdoptChipOutcome::Full,
        AddChipOutcome::Stale => AdoptChipOutcome::Stale,
    }
}
