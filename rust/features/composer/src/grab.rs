//! Grabbed browser elements in the composer draft (`composer.tsx` `receiveGrabbedElement`,
//! `mergeFailedSendGrabbedElements`, `removeGrabbedElement`).
//!
//! Main validates and masks each grab; the composer merges it into the draft with
//! `materializeGrabbedElementDraft` and shows it as a chip (`GrabbedElementChips mode="composer"`).

use aiden_shared::browser_element_grab::{
    GrabbedElementCapture, GrabbedElementContextV1, MAX_GRABBED_ELEMENTS_PER_MESSAGE, MaterializeRejectReason,
    grabbed_element_dedup_key, grabbed_element_thumbnail_id, is_grabbed_element_thumbnail_id,
    materialize_grabbed_element_draft,
};

use crate::ComposerState;

/// `BROWSER_ELEMENT_GRAB_UNAVAILABLE` (`browser-element-grab-delivery.ts`).
pub const BROWSER_ELEMENT_GRAB_UNAVAILABLE: &str =
    "The chat composer is not available. Finish the current question or return to a chat, then grab an element again.";

/// What [`receive_grabbed_element`] did with one capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrabReceipt {
    /// The composer took the delivery (`receive` returned `true`), including a refused one that
    /// told the person why.
    pub delivered: bool,
    /// The polite status line (`setAttachmentStatus`).
    pub status: Option<String>,
    /// An info toast to show (`toast.info`), for a refused grab.
    pub toast: Option<String>,
    /// Focus the message box afterwards (`!capture.keepActive`).
    pub focus: bool,
}

/// `receiveGrabbedElement`: merges a sanitized grab into the draft. `available` is the
/// composer's own delivery fence (`!firstSendPending && !sendPending && available()`).
pub fn receive_grabbed_element(
    state: &mut ComposerState,
    capture: &GrabbedElementCapture,
    available: bool,
) -> GrabReceipt {
    if !available || state.sending {
        return GrabReceipt { delivered: false, status: None, toast: None, focus: false };
    }
    let result = materialize_grabbed_element_draft(capture, &state.grabbed_elements, &state.attachments);
    if !result.accepted {
        let message = match result.reason {
            Some(MaterializeRejectReason::Limit) => {
                format!("Up to {MAX_GRABBED_ELEMENTS_PER_MESSAGE} browser elements per message.")
            }
            _ => "This message has reached the browser element data limit.".to_owned(),
        };
        state.grabbed_status = Some(message.clone());
        return GrabReceipt { delivered: true, status: Some(message.clone()), toast: Some(message), focus: false };
    }
    state.attachments = result.attachments;
    state.grabbed_elements = result.elements;
    state.client_send_blocked_reason = None;
    let label = &result.element.label;
    let status = if result.replaced {
        format!("Updated {label} in this message.")
    } else if result.thumbnail_skipped {
        format!("Added {label} without a screenshot because of attachment limits.")
    } else {
        format!("Added {label} to this message.")
    };
    state.grabbed_status = Some(status.clone());
    GrabReceipt { delivered: true, status: Some(status), toast: None, focus: capture.keep_active != Some(true) }
}

/// `mergeFailedSendGrabbedElements`: the submitted elements first, then any grabbed meanwhile,
/// deduplicated and capped at `MAX_GRABBED_ELEMENTS_PER_MESSAGE`.
pub fn merge_failed_send_grabbed_elements(
    submitted: &[GrabbedElementContextV1],
    current: &[GrabbedElementContextV1],
) -> Vec<GrabbedElementContextV1> {
    if submitted.is_empty() {
        return current.to_vec();
    }
    if current.is_empty() {
        return submitted.to_vec();
    }
    let mut merged = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for element in submitted.iter().chain(current) {
        if !seen.insert(grabbed_element_dedup_key(element)) {
            continue;
        }
        merged.push(element.clone());
        if merged.len() >= MAX_GRABBED_ELEMENTS_PER_MESSAGE {
            break;
        }
    }
    merged
}

/// Gives a message box the grabbed elements of a refused message back, before the ones grabbed since.
/// `attachments` holds the pictures of both: one whose element has no place any more goes, since
/// without it nobody could see or remove it.
pub fn give_back_grabbed_elements(
    submitted: &[GrabbedElementContextV1],
    elements: &mut Vec<GrabbedElementContextV1>,
    attachments: &mut Vec<aiden_protocol::Attachment>,
) {
    *elements = merge_failed_send_grabbed_elements(submitted, elements);
    let pictures: std::collections::HashSet<String> = elements.iter().filter_map(thumbnail_of).collect();
    attachments.retain(|a| !is_grabbed_element_thumbnail_id(&a.id) || pictures.contains(a.id.as_str()));
}

/// The id of the attachment that is `element`'s picture, if it has one.
fn thumbnail_of(element: &GrabbedElementContextV1) -> Option<String> {
    element.thumbnail_attachment_id.clone().or_else(|| grabbed_element_thumbnail_id(&element.id).ok())
}

/// `removeGrabbedElement`: drops the element and its linked `grab-thumb_<id>` attachment.
pub fn remove_grabbed_element(state: &mut ComposerState, id: &str) -> bool {
    let Some(index) = state.grabbed_elements.iter().position(|e| e.id == id) else {
        return false;
    };
    let removed = state.grabbed_elements.remove(index);
    if let Some(thumb) = thumbnail_of(&removed) {
        state.attachments.retain(|a| a.id != thumb);
    }
    if state.grabbed_chip_open.as_deref() == Some(id) {
        state.grabbed_chip_open = None;
        state.grabbed_chip_pinned = false;
    }
    state.grabbed_status = Some(format!("Removed {}.", removed.label));
    true
}

/// Whether a picture other than a grabbed element's thumbnail is among `attachments`.
pub fn shows_image(attachments: &[aiden_protocol::Attachment]) -> bool {
    attachments
        .iter()
        .any(|a| a.kind == aiden_protocol::AttachmentKind::Image && !is_grabbed_element_thumbnail_id(&a.id))
}

/// `withoutGrabbedElementThumbnails`: the attachments the generic strip shows (a grabbed
/// element's linked thumbnail lives in its chip, not as a second card).
pub fn visible_attachment_indices(state: &ComposerState) -> Vec<usize> {
    state
        .attachments
        .iter()
        .enumerate()
        .filter(|(_, a)| !is_grabbed_element_thumbnail_id(&a.id))
        .map(|(i, _)| i)
        .collect()
}
