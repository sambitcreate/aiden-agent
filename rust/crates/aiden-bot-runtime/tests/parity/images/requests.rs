//! rust-only: the media-trimming cases of `main/services/bot-runtime/bot-extension.test.ts` as of
//! main `c4eed4f557` (#1147).
//!
//! port-of: main/services/bot-runtime/bot-extension.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_agent_runtime::media::{OLDER_TOOL_IMAGE_NOTE, OLDER_USER_IMAGE_NOTE};
use aiden_bot_runtime::durable_harness::SubmitInput;
use aiden_bot_runtime::tools::{BotToolCandidate, BotToolReplay, to_aiden};
use aiden_json::Object;
use aiden_pi_ai::{Content, ImageContent};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::support::{FauxModels, faux_call, faux_text, faux_tool_use, open_extension_harness};

/// Returns a new canvas image on every call.
struct CanvasRead {
    parameters: aiden_json::Value,
    reads: AtomicUsize,
}

#[async_trait::async_trait]
impl AgentTool for CanvasRead {
    fn name(&self) -> &str {
        "canvas_read"
    }
    fn description(&self) -> &str {
        "Read a design canvas image"
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let index = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
        let mut result = AgentToolResult::text(format!("frame-{index}"));
        result
            .content
            .push(Content::Image(ImageContent { data: format!("canvas-{index}"), mime_type: "image/png".to_owned() }));
        Ok(result)
    }
}

/// A Bot reads the canvas `reads` times after the person sent a mockup. Returns its last request
/// and the images that request carries.
async fn last_request(reads: usize, image_input: bool) -> (String, Vec<String>) {
    let tool =
        CanvasRead { parameters: to_aiden(&json!({ "type": "object", "properties": {} })), reads: AtomicUsize::new(0) };
    let tool = BotToolCandidate::new(Arc::new(tool), Some(BotToolReplay::Safe));
    let mut replies: Vec<_> = (0..reads)
        .map(|index| faux_tool_use(vec![faux_call(&format!("read-{index}"), "canvas_read", json!({}))]))
        .collect();
    replies.push(faux_text("All frames checked."));
    let models = FauxModels::new(replies);
    let (harness, root) = open_extension_harness(models.clone(), vec![tool], Some(image_input)).await;
    let content = json!([
        { "type": "text", "text": "Compare my mockup with the canvas" },
        { "type": "image", "data": "user-mockup", "mimeType": "image/png" },
    ]);
    let input = SubmitInput { content, ..SubmitInput::input("") };
    root.submit(input).await.unwrap().wait().await.unwrap();
    let request = models.messages.lock().unwrap().last().cloned().unwrap();
    harness.close().await.unwrap();
    let images = request
        .iter()
        .filter_map(|message| message.get("content").and_then(Value::as_array))
        .flatten()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("image"))
        .filter_map(|part| part.get("data").and_then(Value::as_str).map(str::to_owned))
        .collect();
    (Value::Array(request).to_string(), images)
}

/// ts: bot beforeRequest applies unified media trimming across user attachments and non-screenshot tool images
/// rust-only: bot beforeRequest applies unified media trimming across user attachments and
/// non-screenshot tool images. Main cuts the person's image too while the Bot works on their message
/// (screenshot-trimming.ts:98-120), which is wrong (ELECTRON-DEFECTS.md)
#[tokio::test]
async fn a_bots_request_counts_the_persons_image_with_every_tool_image() {
    let (request, images) = last_request(8, true).await;
    assert_eq!(images, ["user-mockup", "canvas-7", "canvas-8"]);
    assert!(!request.contains(OLDER_USER_IMAGE_NOTE) && request.contains(OLDER_TOOL_IMAGE_NOTE), "{request}");
}

/// ts: bot beforeRequest still trims inline tool images for a Bot switched to a text-only model
#[tokio::test]
async fn a_text_only_bot_keeps_the_image_reference_and_trims_tool_images() {
    let (request, images) = last_request(9, false).await;
    assert_eq!(images, ["canvas-7", "canvas-8", "canvas-9"]);
    assert!(request.contains("Attached image reference: image_img-"), "{request}");
    assert!(!request.contains("user-mockup"), "{request}");
}
