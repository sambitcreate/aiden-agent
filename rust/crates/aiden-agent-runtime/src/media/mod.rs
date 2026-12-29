//! `main/services/screenshot-trimming.ts`: inline images in a model request, trimmed in batches,
//! and the media limits learned from provider rejections ([`limits`], [`persistence`]).
//!
//! A prompt cache reuses only a byte-identical prefix. Dropping the oldest image on every step
//! edits an earlier message on every request, so the cache misses every time. Instead a request
//! carries every inline image until the kept ones pass a high-water mark, and then the oldest are
//! cut in one go. Between cuts earlier messages stay byte-identical.
//!
//! The cut is a pure function of the transcript and the active limits, so a retried or resumed
//! request renders the same bytes. The images of a message the model has yet to answer are never cut.
//! Workspace chats, child agents and Bots all trim through this
//! module, counting the person's attachments and every tool result together. Only the outbound
//! request is trimmed; the stored transcript keeps every image.

pub mod limits;
pub mod persistence;

use std::ops::Range;
use std::sync::Arc;

use aiden_agent_core::{AgentMessage, AgentToolResultMessage};
use aiden_pi_ai::{Content, MessageContent, StopReason, UserMessage};
pub use aiden_shared::provider_failure::PICTURES_REFUSED;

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

/// One message of a transcript, as [`images_left_out`] reads it. `sizes` are its images' base64 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaTurn {
    /// The person's message.
    Person { sizes: Vec<usize> },
    /// A tool's result.
    Tool { sizes: Vec<usize> },
    /// What the model said.
    Model(ModelReply),
}

/// How a model's reply leaves the pictures it was asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelReply {
    /// It answered.
    Answered,
    /// It goes on with tools, or its request failed.
    Unfinished,
    /// The provider refused the request for its pictures.
    Refused,
}

impl ModelReply {
    /// Reads a reply. `calls_tools`: tool results follow it.
    pub fn of(stop_reason: StopReason, error: Option<&str>, calls_tools: bool) -> Self {
        match stop_reason {
            StopReason::Error => match error {
                Some(PICTURES_REFUSED) => Self::Refused,
                Some(error) if limits::media_rejection(error).is_some() => Self::Refused,
                _ => Self::Unfinished,
            },
            StopReason::Aborted => Self::Unfinished,
            _ if calls_tools => Self::Unfinished,
            _ => Self::Answered,
        }
    }
}

/// Which images a request leaves out, in transcript order.
///
/// `screenshotsLeftOut`, except that the images of the person's newest message are never cut before it
/// is answered: main counts them like any other, so of five new pictures after four old ones the model
/// saw three (ELECTRON-DEFECTS.md). Pictures the provider refused go once the person writes again, or no
/// later request could be sent. A longer history never brings back an image a shorter one left out.
pub fn images_left_out(turns: impl IntoIterator<Item = MediaTurn>, limits: ScreenshotTrimLimits) -> Vec<bool> {
    let mut kept = KeptImages { limits, sizes: Vec::new(), out: Vec::new(), held: 0..0, count: 0, bytes: 0 };
    let mut last = None;
    for turn in turns {
        match &turn {
            MediaTurn::Person { sizes } => {
                // Words the person adds before or while the model works belong to the message it works on.
                // Under tighter limits the request before may have been refused for these images.
                let adds_words = sizes.is_empty()
                    && match last {
                        Some(MediaTurn::Tool { .. }) => true,
                        Some(MediaTurn::Person { .. }) => limits == SCREENSHOT_TRIM_LIMITS,
                        Some(MediaTurn::Model(_)) | None => false,
                    };
                if !adds_words {
                    kept.release(last == Some(MediaTurn::Model(ModelReply::Refused)));
                    let first = kept.sizes.len();
                    kept.held = first..first + sizes.len();
                }
                sizes.iter().for_each(|size| kept.add(*size));
            }
            MediaTurn::Tool { sizes } => sizes.iter().for_each(|size| kept.add(*size)),
            MediaTurn::Model(ModelReply::Answered) => kept.release(false),
            MediaTurn::Model(ModelReply::Unfinished | ModelReply::Refused) => {}
        }
        last = Some(turn);
    }
    kept.out
}

struct KeptImages {
    limits: ScreenshotTrimLimits,
    sizes: Vec<usize>,
    out: Vec<bool>,
    /// The images of the person's newest message, until it is answered.
    held: Range<usize>,
    count: usize,
    bytes: usize,
}

impl KeptImages {
    fn add(&mut self, size: usize) {
        self.sizes.push(size);
        self.out.push(false);
        self.count += 1;
        self.bytes += size;
        self.cut_if_full();
    }

    fn leave_out(&mut self, index: usize) {
        self.out[index] = true;
        self.count -= 1;
        self.bytes -= self.sizes[index];
    }

    /// Cuts the oldest images in one go once the kept ones pass the high-water mark.
    fn cut_if_full(&mut self) {
        let limits = self.limits;
        if self.count <= limits.max_images && self.bytes <= limits.max_bytes {
            return;
        }
        let drop_all_allowed = limits.allow_drop_all || limits.max_images == 0 || limits.keep_images == 0;
        for index in 0..self.sizes.len() {
            if self.count <= limits.keep_images && self.bytes <= limits.keep_bytes {
                return;
            }
            let newest_stays = index + 1 == self.sizes.len()
                && ((limits.max_images >= 1 && self.sizes[index] <= limits.max_bytes) || !drop_all_allowed);
            if !self.out[index] && !self.held.contains(&index) && !newest_stays {
                self.leave_out(index);
            }
        }
    }

    /// The person's message is answered or another follows: its images are like any other from now on.
    fn release(&mut self, refused: bool) {
        let held = std::mem::replace(&mut self.held, 0..0);
        if refused {
            held.filter(|index| !self.out[*index]).collect::<Vec<_>>().into_iter().for_each(|i| self.leave_out(i));
        } else if self.limits != SCREENSHOT_TRIM_LIMITS {
            // Tighter limits come from a refusal, which these images may have caused.
            self.cut_if_full();
        }
    }
}

/// Whether the person's newest message has pictures, which nothing but the person can make fewer.
pub fn newest_message_has_images(turns: impl Iterator<Item = MediaTurn>) -> bool {
    let sizes = turns.filter_map(|turn| match turn {
        MediaTurn::Person { sizes } => Some(sizes),
        MediaTurn::Tool { .. } | MediaTurn::Model(_) => None,
    });
    sizes.last().is_some_and(|sizes| !sizes.is_empty())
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

/// `messages` as [`images_left_out`] reads them.
pub fn media_turns(messages: &[AgentMessage]) -> impl Iterator<Item = MediaTurn> + '_ {
    messages.iter().filter_map(|message| match message {
        AgentMessage::User(_) => Some(MediaTurn::Person { sizes: image_sizes(message).collect() }),
        AgentMessage::ToolResult(_) => Some(MediaTurn::Tool { sizes: image_sizes(message).collect() }),
        AgentMessage::Assistant(reply) => {
            let calls_tools = reply.content.iter().any(|part| matches!(part, Content::ToolCall(_)));
            Some(MediaTurn::Model(ModelReply::of(reply.stop_reason, reply.error_message.as_deref(), calls_tools)))
        }
        _ => None,
    })
}

/// `trimScreenshots` with `limits`: images a batch cut leaves out become fixed notes.
pub fn trim_request_media(messages: Vec<AgentMessage>, limits: ScreenshotTrimLimits) -> Vec<AgentMessage> {
    let left_out = images_left_out(media_turns(&messages), limits);
    if !left_out.contains(&true) {
        return messages;
    }
    let mut left_out = left_out.into_iter();
    let mut cut = |content: Vec<Content>, tool_name: Option<&str>| -> Vec<Content> {
        content
            .into_iter()
            .map(|part| match part {
                Content::Image(_) if left_out.next() == Some(true) => Content::text(omitted_image_note(tool_name)),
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
