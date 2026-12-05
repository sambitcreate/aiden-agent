//! `api/transform-messages.js`: replay-safe history for a target model.

use std::collections::{HashMap, HashSet};

use crate::types::{
    AssistantMessage, Content, Message, MessageContent, Model, StopReason, TextContent, ToolCall, ToolResultMessage,
};

const NON_VISION_USER_IMAGE_PLACEHOLDER: &str = "(image omitted: model does not support images)";
const NON_VISION_TOOL_IMAGE_PLACEHOLDER: &str = "(tool image omitted: model does not support images)";
const ERROR_TOOL_IMAGE_PLACEHOLDER: &str = "(image attached after the tool results)";

/// A tool-call id normalizer: `(id, source assistant message) -> id`.
pub type NormalizeToolCallId<'a> = &'a dyn Fn(&str, &AssistantMessage) -> String;

fn replace_images_with_placeholder(content: &[Content], placeholder: &str) -> Vec<Content> {
    let mut result = Vec::with_capacity(content.len());
    let mut previous_was_placeholder = false;
    for block in content {
        if matches!(block, Content::Image(_)) {
            if !previous_was_placeholder {
                result.push(Content::text(placeholder));
            }
            previous_was_placeholder = true;
            continue;
        }
        previous_was_placeholder = matches!(block, Content::Text(t) if t.text == placeholder);
        result.push(block.clone());
    }
    result
}

/// `splitErrorToolResultImages(msg)`: `(content, caption, images)` for an error result with images.
pub fn split_error_tool_result_images(msg: &ToolResultMessage) -> Option<(Vec<Content>, String, Vec<Content>)> {
    if !msg.is_error {
        return None;
    }
    let images: Vec<Content> = msg.content.iter().filter(|b| matches!(b, Content::Image(_))).cloned().collect();
    if images.is_empty() {
        return None;
    }
    Some((
        replace_images_with_placeholder(&msg.content, ERROR_TOOL_IMAGE_PLACEHOLDER),
        format!("Images from the error result of tool call {} ({}):", msg.tool_call_id, msg.tool_name),
        images,
    ))
}

fn downgrade_unsupported_images(messages: &[Message], model: &Model) -> Vec<Message> {
    if model.accepts_images() {
        return messages.to_vec();
    }
    messages
        .iter()
        .map(|msg| match msg {
            Message::User(user) => match &user.content {
                MessageContent::Blocks(blocks) => {
                    let mut user = user.clone();
                    user.content = MessageContent::Blocks(replace_images_with_placeholder(
                        blocks,
                        NON_VISION_USER_IMAGE_PLACEHOLDER,
                    ));
                    Message::User(user)
                }
                MessageContent::Text(_) => msg.clone(),
            },
            Message::ToolResult(result) => {
                let mut result = result.clone();
                result.content = replace_images_with_placeholder(&result.content, NON_VISION_TOOL_IMAGE_PLACEHOLDER);
                Message::ToolResult(result)
            }
            _ => msg.clone(),
        })
        .collect()
}

/// `transformMessages(messages, model, normalizeToolCallId)`. `now` stamps synthesized tool
/// results (pi uses `Date.now()`).
pub fn transform_messages(
    messages: &[Message],
    model: &Model,
    normalize_tool_call_id: Option<NormalizeToolCallId<'_>>,
    now: f64,
) -> Vec<Message> {
    let mut id_map: HashMap<String, String> = HashMap::new();
    let image_aware = downgrade_unsupported_images(messages, model);
    let mut transformed = Vec::with_capacity(image_aware.len());
    for msg in image_aware {
        match msg {
            Message::ToolResult(mut result) => {
                if let Some(id) = id_map.get(&result.tool_call_id)
                    && *id != result.tool_call_id
                {
                    result.tool_call_id = id.clone();
                }
                transformed.push(Message::ToolResult(result));
            }
            Message::Assistant(assistant) => {
                let same_model =
                    assistant.provider == model.provider && assistant.api == model.api && assistant.model == model.id;
                let mut content = Vec::with_capacity(assistant.content.len());
                for block in &assistant.content {
                    match block {
                        Content::Thinking(thinking) => {
                            if !same_model {
                                continue;
                            }
                            let signed = thinking.redacted.unwrap_or(false)
                                || thinking.thinking_signature.as_deref().is_some_and(|s| !s.is_empty());
                            if signed || !thinking.thinking.trim().is_empty() {
                                content.push(block.clone());
                            }
                        }
                        Content::Text(text) => {
                            if same_model {
                                content.push(block.clone());
                            } else {
                                content
                                    .push(Content::Text(TextContent { text: text.text.clone(), text_signature: None }));
                            }
                        }
                        Content::ToolCall(call) => {
                            let mut call: ToolCall = call.clone();
                            if !same_model {
                                call.thought_signature = None;
                                if let Some(normalize) = normalize_tool_call_id {
                                    let normalized = normalize(&call.id, &assistant);
                                    if normalized != call.id {
                                        id_map.insert(call.id.clone(), normalized.clone());
                                        call.id = normalized;
                                    }
                                }
                            }
                            content.push(Content::ToolCall(call));
                        }
                        Content::Image(_) => content.push(block.clone()),
                    }
                }
                transformed.push(Message::Assistant(AssistantMessage { content, ..assistant }));
            }
            other => transformed.push(other),
        }
    }

    let mut result = Vec::with_capacity(transformed.len());
    let mut pending: Vec<ToolCall> = Vec::new();
    let mut existing: HashSet<String> = HashSet::new();
    let mut held: Vec<Message> = Vec::new();
    let close = |result: &mut Vec<Message>,
                 pending: &mut Vec<ToolCall>,
                 existing: &mut HashSet<String>,
                 held: &mut Vec<Message>| {
        for call in pending.drain(..) {
            if !existing.contains(&call.id) {
                result.push(Message::ToolResult(ToolResultMessage {
                    tool_call_id: call.id,
                    tool_name: call.name,
                    content: vec![Content::text("No result provided")],
                    details: None,
                    is_error: true,
                    timestamp: now,
                }));
            }
        }
        existing.clear();
        result.append(held);
    };
    for msg in transformed {
        match &msg {
            Message::Assistant(assistant) => {
                close(&mut result, &mut pending, &mut existing, &mut held);
                if matches!(assistant.stop_reason, StopReason::Error | StopReason::Aborted) {
                    continue;
                }
                let calls: Vec<ToolCall> = assistant
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        Content::ToolCall(c) => Some(c.clone()),
                        _ => None,
                    })
                    .collect();
                if !calls.is_empty() {
                    pending = calls;
                    existing.clear();
                }
                result.push(msg);
            }
            Message::ToolResult(tool_result) => {
                existing.insert(tool_result.tool_call_id.clone());
                result.push(msg);
            }
            Message::System(_) => {
                if pending.is_empty() {
                    result.push(msg);
                } else {
                    held.push(msg);
                }
            }
            Message::User(_) => {
                close(&mut result, &mut pending, &mut existing, &mut held);
                result.push(msg);
            }
        }
    }
    close(&mut result, &mut pending, &mut existing, &mut held);
    result
}
