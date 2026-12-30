//! `projectMessagesForModel` (`main/services/generation-context.ts`): a journal keeps every picture
//! and PDF whatever model reads it, and each request shows them as its model can take them.

use std::collections::HashSet;

use aiden_agent_core::{AgentMessage, AgentToolResultMessage};
use aiden_pi_ai::types::{ImageContent, UserMessage};
use aiden_pi_ai::{Content, Message, MessageContent, Model};
use aiden_shared::pdf_names::pdf_name;

const OMITTED_IMAGE_TEXT: &str =
    "[Image content retained in Aiden's private journal but omitted from this text-only model request.]";

/// What a model without PDF input reads in place of `pdf`.
pub fn pdf_as_text(pdf: &ImageContent) -> String {
    aiden_pdf::attached_pdf_text(&pdf.data, &pdf_name(&pdf.data))
}

/// `content` as the model takes it, or `None` when that changes nothing.
fn project_content(content: &[Content], supports_images: bool, supports_pdf: bool) -> Option<Vec<Content>> {
    let taken = |image: &ImageContent| if image.is_pdf() { supports_pdf } else { supports_images };
    if !content.iter().any(|part| matches!(part, Content::Image(image) if !taken(image))) {
        return None;
    }
    let mut omitted_image = false;
    let mut next = Vec::with_capacity(content.len());
    for part in content {
        match part {
            Content::Image(image) if taken(image) => next.push(part.clone()),
            Content::Image(pdf) if pdf.is_pdf() => next.push(Content::text(pdf_as_text(pdf))),
            Content::Image(_) => omitted_image = true,
            _ => next.push(part.clone()),
        }
    }
    if omitted_image {
        next.push(Content::text(OMITTED_IMAGE_TEXT));
    }
    Some(next)
}

/// `projectMessagesForModel(messages, supportsImages, supportsPdf)`: a request to a model without
/// images says once per message that some were left out, and one to a model without PDF input has the
/// text of each PDF. Reading a PDF for the first time blocks: see [`read_pdfs_ahead`].
pub fn project_messages_for_model(
    messages: &[AgentMessage],
    supports_images: bool,
    supports_pdf: bool,
) -> Vec<AgentMessage> {
    let project = |content: &[Content]| project_content(content, supports_images, supports_pdf);
    messages
        .iter()
        .map(|message| {
            match message {
                AgentMessage::User(UserMessage { content: MessageContent::Blocks(blocks), timestamp }) => {
                    project(blocks).map(|next| {
                        AgentMessage::User(UserMessage { content: MessageContent::Blocks(next), timestamp: *timestamp })
                    })
                }
                AgentMessage::ToolResult(result) => project(&result.content)
                    .map(|content| AgentMessage::ToolResult(AgentToolResultMessage { content, ..result.clone() })),
                _ => None,
            }
            .unwrap_or_else(|| message.clone())
        })
        .collect()
}

/// [`project_messages_for_model`] for the PDFs of a request `aiden serve` builds itself.
pub fn project_request_pdfs(messages: &mut [Message], model: &Model) {
    if model.accepts_pdfs() {
        return;
    }
    for message in messages {
        let content = match message {
            Message::User(UserMessage { content: MessageContent::Blocks(blocks), .. }) => blocks,
            Message::ToolResult(result) => &mut result.content,
            _ => continue,
        };
        if let Some(next) = project_content(content, true, false) {
            *content = next;
        }
    }
}

/// `messages` with each PDF as so much text as its size stands for, for a reading of the context that
/// must not wait until the PDFs are read.
pub fn estimate_pdfs(mut messages: Vec<AgentMessage>) -> Vec<AgentMessage> {
    for message in &mut messages {
        let content = match message {
            AgentMessage::User(UserMessage { content: MessageContent::Blocks(blocks), .. }) => blocks,
            AgentMessage::ToolResult(result) => &mut result.content,
            _ => continue,
        };
        for part in content {
            if let Content::Image(pdf) = part
                && pdf.is_pdf()
            {
                let bytes = pdf.data.len() as f64 * 0.75;
                *part = Content::text("x".repeat(aiden_pdf::priced_text_chars(bytes)));
            }
        }
    }
    messages
}

/// `messages` without the bytes of their images and PDFs, which cost the same whatever they hold: a
/// reading of the context is made again with each typed word.
pub fn without_media_bytes(mut messages: Vec<AgentMessage>) -> Vec<AgentMessage> {
    for message in &mut messages {
        let content = match message {
            AgentMessage::User(UserMessage { content: MessageContent::Blocks(blocks), .. }) => blocks,
            AgentMessage::ToolResult(result) => &mut result.content,
            _ => continue,
        };
        for part in content {
            if let Content::Image(image) = part {
                "x".clone_into(&mut image.data);
            }
        }
    }
    messages
}

fn pdfs(content: &[Content]) -> impl Iterator<Item = &str> {
    content.iter().filter_map(|part| match part {
        Content::Image(file) if file.is_pdf() => Some(file.data.as_str()),
        _ => None,
    })
}

/// Reads the texts of these parts' PDFs off the async threads, so that the request built from them
/// finds them read. Does nothing without a PDF.
pub async fn read_pdfs_ahead<'a>(contents: impl IntoIterator<Item = &'a [Content]>) {
    let files: HashSet<String> = contents.into_iter().flat_map(pdfs).map(str::to_owned).collect();
    if files.is_empty() {
        return;
    }
    let read = tokio::task::spawn_blocking(move || {
        aiden_pdf::read_pdf_texts_ahead(files.iter().map(String::as_str));
    });
    // Reading does not panic, and if it did, the request would read the file itself.
    drop(read.await);
}

/// The parts of the messages that can carry a PDF.
pub fn message_contents(messages: &[AgentMessage]) -> impl Iterator<Item = &[Content]> {
    messages.iter().filter_map(|message| match message {
        AgentMessage::User(UserMessage { content: MessageContent::Blocks(blocks), .. }) => Some(blocks.as_slice()),
        AgentMessage::ToolResult(result) => Some(result.content.as_slice()),
        _ => None,
    })
}

/// [`message_contents`] of a request.
pub fn request_contents(messages: &[Message]) -> impl Iterator<Item = &[Content]> {
    messages.iter().filter_map(|message| match message {
        Message::User(UserMessage { content: MessageContent::Blocks(blocks), .. }) => Some(blocks.as_slice()),
        Message::ToolResult(result) => Some(result.content.as_slice()),
        _ => None,
    })
}
