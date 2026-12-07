//! Which call produced each image of a reply (`renderer/shared/image-placements.ts` and
//! `parseChatImagePlacements` of `renderer/shared/chat-artifacts.ts`).
//!
//! Shared by the desktop transcript and the Remote projection, so every client places an image
//! at the same row. Replies saved before every image recorded its producing call keep shown and
//! shared images unplaced; [`with_inferred_image_placements`] pairs them only when the pairing is
//! unambiguous, per source.

use aiden_json::{Object, Value};

/// `MAX_PLACEMENTS` (`chat-artifacts.ts`).
pub const MAX_IMAGE_PLACEMENTS: usize = 40;
/// `MAX_ID_CHARS` (`chat-artifacts.ts`).
const MAX_ID_CHARS: usize = 256;
/// `share_image` attachment ids; every other assistant image came from the display path.
const SHARED_IMAGE_ID_PREFIX: &str = "shared_";

/// `isToolCallId`: a non-empty string of at most 256 characters.
fn is_tool_call_id(value: &str) -> bool {
    !value.is_empty() && value.encode_utf16().count() <= MAX_ID_CHARS
}

/// `parseChatImagePlacements`: lenient, the first 40 entries, first placement per attachment.
pub fn parse_chat_image_placements(value: Option<&Value>) -> Option<Vec<Value>> {
    let entries = value?.as_array()?;
    let mut seen = std::collections::HashSet::new();
    let mut placements = Vec::new();
    for entry in entries.iter().take(MAX_IMAGE_PLACEMENTS) {
        let Some(record) = entry.as_object() else { continue };
        let (Some(attachment), Some(call)) =
            (record.get("attachmentId").and_then(Value::as_str), record.get("toolCallId").and_then(Value::as_str))
        else {
            continue;
        };
        if !is_tool_call_id(attachment) || !is_tool_call_id(call) || !seen.insert(attachment.to_owned()) {
            continue;
        }
        let mut out = Object::new();
        out.insert("attachmentId", attachment.into());
        out.insert("toolCallId", call.into());
        placements.push(Value::Object(out));
    }
    (!placements.is_empty()).then_some(placements)
}

/// One image a reply presented, with the call that presented it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentedImage {
    /// The attachment id.
    pub attachment_id: String,
    /// `display_image`, `share_image` or `generate_image`.
    pub tool: String,
    /// The provider's raw tool-call id that produced it (`ImageArtifactSource.toolCallId`).
    pub tool_call_id: String,
}

/// `imageAttachmentPlacements(ledger, attachments)`: each presented image at the public `call-N`
/// id of the raw call that produced it, resolved through the run's timeline
/// (`imagePlacements.setResolver(timeline.publicToolCallId)`). An image whose call the timeline
/// does not carry stays unplaced; later reads infer placements only when unambiguous.
pub fn present_image_placements(presented: &[PresentedImage], public_tool_call_ids: &Object) -> Option<Vec<Value>> {
    let mut seen = std::collections::HashSet::new();
    let mut placements = Vec::new();
    for image in presented {
        let Some(call) = public_tool_call_ids.get(&image.tool_call_id).and_then(Value::as_str) else {
            continue;
        };
        if !is_tool_call_id(&image.attachment_id) || !is_tool_call_id(call) || !seen.insert(&image.attachment_id) {
            continue;
        }
        let mut out = Object::new();
        out.insert("attachmentId", image.attachment_id.as_str().into());
        out.insert("toolCallId", call.into());
        placements.push(Value::Object(out));
    }
    (!placements.is_empty()).then_some(placements)
}

/// `withInferredImagePlacements(timeline, attachments, placements)`: replies saved before every
/// image recorded its call pair each source's unplaced images with its completed calls that own
/// no image, in order, and only when the pairing is unambiguous.
pub fn with_inferred_image_placements(
    timeline: Option<&Value>,
    attachments: &[Value],
    placements: &[(String, String)],
) -> Vec<(String, String)> {
    let Some(timeline) = timeline else { return placements.to_vec() };
    let placed_calls: std::collections::HashSet<&str> = placements.iter().map(|(_, call)| call.as_str()).collect();
    let (mut open_shared, mut open_displayed) = (Vec::new(), Vec::new());
    let mut unplaced_generate_call = false;
    for step in timeline.get("steps").and_then(Value::as_array).into_iter().flatten() {
        if step.get("kind").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        let Some(call) = step.get("toolCallId").and_then(Value::as_str) else { continue };
        if placed_calls.contains(call) {
            continue;
        }
        let tool = step.get("toolName").and_then(Value::as_str);
        if tool == Some("generate_image") {
            unplaced_generate_call = true;
        }
        if step.get("status").and_then(Value::as_str) != Some("completed") {
            continue;
        }
        match tool {
            Some("share_image") => open_shared.push(call.to_owned()),
            Some("display_image") => open_displayed.push(call.to_owned()),
            _ => {}
        }
    }
    let placed: std::collections::HashSet<&str> = placements.iter().map(|(id, _)| id.as_str()).collect();
    let (mut unplaced_shared, mut unplaced_displayed) = (Vec::new(), Vec::new());
    for attachment in attachments {
        let Some(id) = attachment.get("id").and_then(Value::as_str) else { continue };
        if attachment.get("kind").and_then(Value::as_str) != Some("image")
            || placed.contains(id)
            // Visual snapshots come from visuals, never from an image call.
            || aiden_generation_core::messages::is_visual_snapshot_attachment_id(id)
        {
            continue;
        }
        if id.starts_with(SHARED_IMAGE_ID_PREFIX) {
            unplaced_shared.push(id.to_owned());
        } else {
            unplaced_displayed.push(id.to_owned());
        }
    }
    let mut inferred = placements.to_vec();
    for (ids, calls, displayed) in [(unplaced_shared, open_shared, false), (unplaced_displayed, open_displayed, true)] {
        if ids.is_empty() || ids.len() != calls.len() || (displayed && unplaced_generate_call) {
            continue;
        }
        inferred.extend(ids.into_iter().zip(calls));
    }
    inferred
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_json::json;

    fn presented(attachment: &str, tool: &str, call: &str) -> PresentedImage {
        PresentedImage { attachment_id: attachment.to_owned(), tool: tool.to_owned(), tool_call_id: call.to_owned() }
    }

    #[test]
    fn a_presented_image_is_placed_at_the_call_that_produced_it() {
        // The timeline publishes call-1..call-3; the extension saw the provider's raw ids.
        let public = json!({ "raw-1": "call-1", "raw-2": "call-2", "raw-3": "call-3" });
        let presented = [
            presented("a", "display_image", "raw-1"),
            presented("b", "run_command", "raw-2"),
            presented("c", "generate_image", "raw-3"),
        ];
        assert_eq!(
            present_image_placements(&presented, public.as_object().unwrap()).unwrap(),
            vec![
                json!({ "attachmentId": "a", "toolCallId": "call-1" }),
                json!({ "attachmentId": "b", "toolCallId": "call-2" }),
                json!({ "attachmentId": "c", "toolCallId": "call-3" }),
            ]
        );
    }

    #[test]
    fn an_earlier_same_tool_call_that_showed_no_new_image_does_not_take_the_next_image() {
        // display_image ran twice: the first call failed and presented nothing, the second showed
        // image "b". Pairing by order would put "b" on the failed call.
        let public = json!({ "raw-failed": "call-1", "raw-shown": "call-2" });
        let presented = [presented("b", "display_image", "raw-shown")];
        assert_eq!(
            present_image_placements(&presented, public.as_object().unwrap()).unwrap(),
            vec![json!({ "attachmentId": "b", "toolCallId": "call-2" })],
            "the image belongs to the call that presented it, not the earlier call"
        );
    }

    #[test]
    fn a_presented_image_with_no_projected_call_stays_unplaced() {
        let public = json!({ "raw-1": "call-1" });
        let presented = [presented("a", "display_image", "raw-1"), presented("b", "share_image", "raw-unknown")];
        assert_eq!(
            present_image_placements(&presented, public.as_object().unwrap()).unwrap(),
            vec![json!({ "attachmentId": "a", "toolCallId": "call-1" })]
        );
        assert_eq!(present_image_placements(&presented, &Object::new()), None);
    }

    #[test]
    fn stored_placements_are_bounded_deduplicated_and_lenient() {
        let entries: Vec<Value> = (0..45)
            .map(|index| json!({ "attachmentId": format!("image-{index}"), "toolCallId": "call-1", "extra": true }))
            .collect();
        let parsed = parse_chat_image_placements(Some(&Value::Array(entries))).unwrap();
        assert_eq!(parsed.len(), MAX_IMAGE_PLACEMENTS);
        // A malformed entry is dropped, the good ones survive.
        let value =
            json!([{ "attachmentId": "", "toolCallId": "call-1" }, { "attachmentId": "a", "toolCallId": "call-2" }]);
        assert_eq!(
            parse_chat_image_placements(Some(&value)),
            Some(vec![json!({ "attachmentId": "a", "toolCallId": "call-2" })])
        );
        assert_eq!(parse_chat_image_placements(None), None);
        assert_eq!(parse_chat_image_placements(Some(&json!([]))), None);
    }
}
