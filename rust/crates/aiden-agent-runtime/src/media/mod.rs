//! `main/services/screenshot-trimming.ts`: inline images in a model request, trimmed in batches,
//! and the media limits learned from provider rejections ([`limits`], [`persistence`]).
//!
//! A prompt cache reuses only a byte-identical prefix. Dropping the oldest image on every step
//! edits an earlier message on every request, so the cache misses every time. Instead a request
//! carries every inline image until the kept ones pass a high-water mark, and then the oldest are
//! cut in one go. Between cuts earlier messages stay byte-identical.
//!
//! The cut is a pure function of the transcript and the active limits, so a retried or resumed
//! request renders the same bytes. Workspace chats, child agents and Bots all trim through this
//! module, counting the person's attachments and every tool result together. Only the outbound
//! request is trimmed; the stored transcript keeps every image.

pub mod limits;
pub mod persistence;

use std::sync::Arc;

use aiden_agent_core::{AgentMessage, AgentToolResultMessage};
use aiden_pi_ai::{Content, MessageContent, UserMessage};

/// What a cut browser screenshot leaves in a request, so the model knows to look again.
pub const OLDER_BROWSER_SCREENSHOT_NOTE: &str =
    "An older screenshot was left out of this request. Take a new snapshot to see the page now.";
/// What a cut screen capture leaves in a request.
pub const OLDER_COMPUTER_SCREENSHOT_NOTE: &str =
    "An older screenshot was left out of this request. Take a new capture to see the screen now.";
/// What a cut image the person attached leaves in a request.
pub const OLDER_USER_IMAGE_NOTE: &str = "An older attached image was left out of this request to stay within the media budget. Ask the person to re-attach it if you need to see it again.";
/// What a cut image from any other tool result leaves in a request.
pub const OLDER_TOOL_IMAGE_NOTE: &str =
    "An older tool image was left out of this request to stay within the media budget.";

const COMPUTER_USE_TOOL_NAME: &str = "computer_use";
const BOT_COMPUTER_TOOL_NAME: &str = "computer";
const BROWSER_SNAPSHOT_TOOL_NAME: &str = "browser_snapshot";

/// The batch thresholds, shared by workspace chats and Bots (`ScreenshotTrimLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenshotTrimLimits {
    /// A cut happens once more than this many images are kept.
    pub max_images: usize,
    /// ...or once the kept images pass this many bytes (base64, as sent).
    pub max_bytes: usize,
    /// A cut leaves at most this many images...
    pub keep_images: usize,
    /// ...and at most this many bytes.
    pub keep_bytes: usize,
    /// Whether a cut may also drop the newest image when it alone passes `max_bytes`. Set only
    /// after a provider's 413 proved that even one image does not fit.
    pub allow_drop_all: bool,
}

const MIB: usize = 1024 * 1024;

/// `SCREENSHOT_TRIM_LIMITS`. The byte marks stay below the smallest whole-request image limit of
/// the providers that take images, so a cut comes before a provider refuses the request.
pub const SCREENSHOT_TRIM_LIMITS: ScreenshotTrimLimits = ScreenshotTrimLimits {
    max_images: 8,
    max_bytes: 15 * MIB,
    keep_images: 3,
    keep_bytes: 8 * MIB,
    allow_drop_all: false,
};

impl Default for ScreenshotTrimLimits {
    fn default() -> Self {
        SCREENSHOT_TRIM_LIMITS
    }
}

/// Reads the limits that apply now; they tighten while a turn runs.
pub type MediaLimitsResolver = Arc<dyn Fn() -> ScreenshotTrimLimits + Send + Sync>;

/// `resolveMediaLimits(mediaLimits)`: the resolver's answer, or the shared defaults.
pub fn resolve_media_limits(resolver: Option<&MediaLimitsResolver>) -> ScreenshotTrimLimits {
    resolver.map_or(SCREENSHOT_TRIM_LIMITS, |resolve| resolve())
}

/// Inline image count and base64 bytes in a request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InlineMediaMeasurement {
    /// Images.
    pub image_count: usize,
    /// Base64 bytes, as sent.
    pub total_bytes: usize,
}

/// How many of the oldest images a request leaves out, given every image's size in transcript
/// order (`screenshotsLeftOut`). Cuts only drop the oldest kept images, so a longer history never
/// brings back an image a shorter one dropped.
pub fn screenshots_left_out(sizes: &[usize], limits: ScreenshotTrimLimits) -> usize {
    let drop_all_allowed = limits.allow_drop_all || limits.max_images == 0 || limits.keep_images == 0;
    let mut first = 0usize;
    let mut bytes = 0usize;
    for (index, &size) in sizes.iter().enumerate() {
        bytes += size;
        if index + 1 - first <= limits.max_images && bytes <= limits.max_bytes {
            continue;
        }
        while first <= index {
            let remaining = index + 1 - first;
            if remaining <= limits.keep_images && bytes <= limits.keep_bytes {
                break;
            }
            let newest_stays = (limits.max_images >= 1 && size <= limits.max_bytes) || !drop_all_allowed;
            if remaining == 1 && newest_stays {
                break;
            }
            bytes -= sizes[first];
            first += 1;
        }
    }
    first
}

/// The note a cut image leaves: `tool_name` is `None` for the person's attachment.
pub fn omitted_image_note(tool_name: Option<&str>) -> &'static str {
    match tool_name {
        None => OLDER_USER_IMAGE_NOTE,
        Some(COMPUTER_USE_TOOL_NAME | BOT_COMPUTER_TOOL_NAME) => OLDER_COMPUTER_SCREENSHOT_NOTE,
        Some(BROWSER_SNAPSHOT_TOOL_NAME) => OLDER_BROWSER_SCREENSHOT_NOTE,
        Some(_) => OLDER_TOOL_IMAGE_NOTE,
    }
}

fn trimmable_parts(message: &AgentMessage) -> &[Content] {
    match message {
        AgentMessage::User(UserMessage { content: MessageContent::Blocks(blocks), .. }) => blocks,
        AgentMessage::ToolResult(result) => &result.content,
        _ => &[],
    }
}

fn image_sizes(message: &AgentMessage) -> impl Iterator<Item = usize> + '_ {
    trimmable_parts(message).iter().filter_map(|part| match part {
        // Base64 is ASCII, so its byte length is its length as sent.
        Content::Image(image) => Some(image.data.len()),
        _ => None,
    })
}

/// `measureInlineMedia`: every inline image across user and tool result messages.
pub fn measure_inline_media(messages: &[AgentMessage]) -> InlineMediaMeasurement {
    messages.iter().flat_map(image_sizes).fold(InlineMediaMeasurement::default(), |sum, size| InlineMediaMeasurement {
        image_count: sum.image_count + 1,
        total_bytes: sum.total_bytes + size,
    })
}

/// `trimScreenshots` with `limits`: images a batch cut leaves out become fixed notes.
pub fn trim_request_media(messages: Vec<AgentMessage>, limits: ScreenshotTrimLimits) -> Vec<AgentMessage> {
    let sizes: Vec<usize> = messages.iter().flat_map(image_sizes).collect();
    let mut left_out = screenshots_left_out(&sizes, limits);
    if left_out == 0 {
        return messages;
    }
    let mut cut = |content: Vec<Content>, tool_name: Option<&str>| -> Vec<Content> {
        content
            .into_iter()
            .map(|part| match part {
                Content::Image(_) if left_out > 0 => {
                    left_out -= 1;
                    Content::text(omitted_image_note(tool_name))
                }
                other => other,
            })
            .collect()
    };
    messages
        .into_iter()
        .map(|message| match message {
            AgentMessage::User(UserMessage { content: MessageContent::Blocks(blocks), timestamp }) => {
                AgentMessage::User(UserMessage { content: MessageContent::Blocks(cut(blocks, None)), timestamp })
            }
            AgentMessage::ToolResult(result) => {
                let content = cut(result.content, Some(&result.tool_name));
                AgentMessage::ToolResult(AgentToolResultMessage { content, ..result })
            }
            other => other,
        })
        .collect()
}

/// `trimRequestScreenshots(messages)` with the shared default limits.
pub fn trim_request_screenshots(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    trim_request_media(messages.to_vec(), SCREENSHOT_TRIM_LIMITS)
}
