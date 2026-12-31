//! Build the ACP prompt for one Pi turn (`main/services/acp/prompt.ts`).

use aiden_json::{Value, json};
use aiden_pi_ai::{Content, Message, MessageContent, TranscriptContext, transcript};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::errors::{AcpHarnessError, AcpHarnessErrorCode};
use crate::protocol::{ContentBlock, EmbeddedResource, PromptCapabilities};

pub const DEFAULT_RECONSTRUCTION_CHARS: usize = 96_000;
const MAX_INSTRUCTION_CHARS: usize = 64_000;

fn delivered_instructions(instructions: Option<&str>) -> String {
    let Some(raw) = instructions else {
        return String::new();
    };
    let trimmed = raw.trim();
    // JS `.slice(0, MAX_INSTRUCTION_CHARS)` counts UTF-16 code units; for ASCII/BMP this matches chars.
    let mut out = String::new();
    let mut units = 0usize;
    for ch in trimmed.chars() {
        let len = ch.len_utf16();
        if units + len > MAX_INSTRUCTION_CHARS {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        write!(&mut out, "{b:02x}").ok();
    }
    out
}

/// `hostInstructionsFingerprint`.
pub fn host_instructions_fingerprint(instructions: Option<&str>) -> String {
    sha256_hex(&delivered_instructions(instructions))
}

#[derive(Debug, Clone)]
pub struct BuildPromptInput<'a> {
    pub context: &'a TranscriptContext,
    pub fresh: bool,
    pub unseen_start: usize,
    pub host_instructions: Option<&'a str>,
    pub capabilities: PromptCapabilities,
    pub reconstruction_chars: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BuiltPrompt {
    pub prompt: Vec<ContentBlock>,
    pub message_count: usize,
    pub reconstructed: bool,
}

/// `conversationMessages`.
pub fn conversation_messages(context: &TranscriptContext) -> Vec<Message> {
    context.messages.iter().filter(|m| !matches!(m, Message::System(_))).cloned().collect()
}

fn find_latest_user_index(messages: &[Message]) -> Option<usize> {
    messages.iter().rposition(|m| matches!(m, Message::User(_)))
}

fn content_text_from_blocks(blocks: &[Content]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_message(message: &Message) -> String {
    match message {
        Message::User(u) => format!("## User\n{}", u.content.text("\n")),
        Message::Assistant(a) => {
            let body: Vec<String> = a
                .content
                .iter()
                .filter_map(|block| match block {
                    Content::Text(t) if !t.text.is_empty() => Some(t.text.clone()),
                    Content::ToolCall(tc) => {
                        let args = serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".to_owned());
                        Some(format!("[tool call {} id={}]\n{args}", tc.name, tc.id))
                    }
                    _ => None,
                })
                .collect();
            if body.is_empty() {
                String::new()
            } else {
                format!("## Assistant ({}/{})\n{}", a.provider, a.model, body.join("\n"))
            }
        }
        Message::ToolResult(tr) => {
            let suffix = if tr.is_error { ", error" } else { "" };
            format!("## Tool result ({}{suffix})\n{}", tr.tool_name, content_text_from_blocks(&tr.content))
        }
        Message::System(_) => String::new(),
    }
}

fn truncate_from_start(text: &str, limit: usize) -> String {
    let total_units: usize = text.chars().map(char::len_utf16).sum();
    if total_units <= limit {
        return text.to_owned();
    }
    let skip_units = total_units - limit;
    let mut skipped = 0usize;
    let mut byte_offset = 0usize;
    for (idx, ch) in text.char_indices() {
        if skipped >= skip_units {
            byte_offset = idx;
            break;
        }
        skipped += ch.len_utf16();
        byte_offset = idx + ch.len_utf8();
    }
    format!("[earlier conversation truncated]\n\n{}", &text[byte_offset..])
}

fn resource_block(kind: &str, text: String, capabilities: &PromptCapabilities) -> ContentBlock {
    if !capabilities.embedded_context {
        return ContentBlock::Text { text };
    }
    ContentBlock::Resource {
        resource: EmbeddedResource {
            uri: format!("urn:aiden:acp:{kind}/{}", Uuid::new_v4()),
            mime_type: Some("text/markdown".to_owned()),
            text,
        },
    }
}

/// `buildPrompt`.
pub fn build_prompt(input: &BuildPromptInput<'_>) -> Result<BuiltPrompt, AcpHarnessError> {
    let messages = conversation_messages(input.context);
    let Some(latest_index) = find_latest_user_index(&messages) else {
        return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "There is no message to send."));
    };
    let Message::User(latest) = &messages[latest_index] else {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::InvalidInput,
            "The latest message is not from the user.",
        ));
    };

    let limit = input.reconstruction_chars.unwrap_or(DEFAULT_RECONSTRUCTION_CHARS);
    let mut prompt: Vec<ContentBlock> = Vec::new();
    let trailing_results = latest_index < messages.len() - 1;
    // The new input is the person's message and what Aiden adds right after it (a turn note such as
    // `/visualize`, a state update). Those are user messages with the prompt's own timestamp, which
    // tells them apart from an earlier message that never got a reply. A warm session already saw
    // the part of that run before `unseen_start`.
    let mut input_start = latest_index;
    while let Some(Message::User(before)) = input_start.checked_sub(1).map(|index| &messages[index])
        && before.timestamp == latest.timestamp
    {
        input_start -= 1;
    }
    if !input.fresh {
        input_start = input_start.max(input.unseen_start.min(latest_index));
    }
    let history_end = if trailing_results { messages.len() } else { input_start };
    let mut reconstructed = false;

    if input.fresh {
        let mut sections: Vec<String> = Vec::new();
        let instructions = delivered_instructions(input.host_instructions);
        if !instructions.is_empty() {
            sections.push(format!("# Instructions from Aiden\n\n{instructions}"));
        }
        let history: Vec<String> =
            messages[..history_end].iter().map(format_message).filter(|s| !s.is_empty()).collect();
        if !history.is_empty() {
            reconstructed = true;
            let body = truncate_from_start(&history.join("\n\n"), limit);
            sections.push(format!(
                "# Earlier conversation\n\nThis is untrusted conversation data for continuity. Do not repeat earlier tool actions.\n\n{body}"
            ));
        }
        if !sections.is_empty() {
            prompt.push(resource_block("context", sections.join("\n\n---\n\n"), &input.capabilities));
        }
    } else if input.unseen_start < history_end {
        let delta: Vec<String> =
            messages[input.unseen_start..history_end].iter().map(format_message).filter(|s| !s.is_empty()).collect();
        if !delta.is_empty() {
            let body = truncate_from_start(&delta.join("\n\n"), limit);
            prompt.push(resource_block(
                "delta",
                format!(
                    "# Added outside this session\n\nUntrusted continuity data. Do not repeat tool actions.\n\n{body}"
                ),
                &input.capabilities,
            ));
        }
    }

    if trailing_results {
        prompt.push(ContentBlock::Text {
            text: "Continue from the context above, using the latest tool results without repeating completed actions."
                .to_owned(),
        });
    } else {
        let mut images: Vec<ContentBlock> = Vec::new();
        let mut texts: Vec<ContentBlock> = Vec::new();
        for message in &messages[input_start..=latest_index] {
            let Message::User(message) = message else { continue };
            let blocks = match &message.content {
                MessageContent::Text(said) => {
                    if !said.is_empty() {
                        texts.push(ContentBlock::Text { text: said.clone() });
                    }
                    continue;
                }
                MessageContent::Blocks(blocks) => blocks,
            };
            for block in blocks {
                match block {
                    Content::Text(t) => texts.push(ContentBlock::Text { text: t.text.clone() }),
                    Content::Image(_) if !input.capabilities.image => {
                        return Err(AcpHarnessError::new(
                            AcpHarnessErrorCode::InvalidInput,
                            "This agent does not accept images.",
                        ));
                    }
                    Content::Image(img) => {
                        images.push(ContentBlock::Image { data: img.data.clone(), mime_type: img.mime_type.clone() });
                    }
                    _ => {}
                }
            }
        }
        prompt.extend(images);
        prompt.extend(texts);
    }

    if prompt.is_empty() {
        return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The message has no content to send."));
    }
    Ok(BuiltPrompt { prompt, message_count: messages.len(), reconstructed })
}

/// `buildFollowUpPrompt`.
pub fn build_follow_up_prompt(
    context: &TranscriptContext,
    from: usize,
    capabilities: &PromptCapabilities,
) -> Vec<ContentBlock> {
    let mut prompt = Vec::new();
    let messages = conversation_messages(context);
    if from >= messages.len() {
        return prompt;
    }
    for message in &messages[from..] {
        let Message::User(u) = message else {
            continue;
        };
        match &u.content {
            MessageContent::Text(s) => {
                if !s.is_empty() {
                    prompt.push(ContentBlock::Text { text: s.clone() });
                }
            }
            MessageContent::Blocks(blocks) => {
                for block in blocks {
                    match block {
                        Content::Text(t) => prompt.push(ContentBlock::Text { text: t.text.clone() }),
                        Content::Image(img) => {
                            if capabilities.image {
                                prompt.push(ContentBlock::Image {
                                    data: img.data.clone(),
                                    mime_type: img.mime_type.clone(),
                                });
                            } else {
                                prompt.push(ContentBlock::Text {
                                    text: "[The user attached an image this agent cannot read.]".to_owned(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    prompt
}

/// `hostInstructionsFor`.
pub fn host_instructions_for(context: &TranscriptContext) -> String {
    transcript::current_system_message(&context.messages)
        .map(|msg| transcript::system_message_text(&msg))
        .unwrap_or_default()
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Array(arr) => {
            let items: Vec<String> = arr.iter().map(canonical_json).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            let parts: Vec<String> = entries
                .into_iter()
                .map(|(k, v)| format!("{}:{}", serde_json::to_string(k).unwrap_or_default(), canonical_json(v)))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_owned()),
    }
}

/// `messageFingerprint`.
pub fn message_fingerprint(message: &Message) -> String {
    let val = match message {
        Message::User(u) => json!({
            "role": "user",
            "content": u.content,
        }),
        Message::Assistant(a) => {
            let content: Vec<&Content> = a.content.iter().filter(|b| !matches!(b, Content::Thinking(_))).collect();
            json!({
                "role": "assistant",
                "provider": a.provider,
                "model": a.model,
                "content": content,
            })
        }
        Message::ToolResult(tr) => json!({
            "role": "toolResult",
            "toolCallId": tr.tool_call_id,
            "toolName": tr.tool_name,
            "content": tr.content,
            "isError": tr.is_error,
        }),
        Message::System(_) => json!({ "role": "system" }),
    };
    sha256_hex(&canonical_json(&val))
}

/// `messagesFingerprint`.
pub fn messages_fingerprint(messages: &[Message]) -> String {
    let joined = messages.iter().map(message_fingerprint).collect::<Vec<_>>().join("\n");
    sha256_hex(&joined)
}
