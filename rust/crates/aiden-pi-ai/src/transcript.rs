//! `utils/text.js` and `utils/transcript.js`: the leading system message, mid-conversation
//! system updates and the tool state they carry.

use aiden_json::{Object, Value};

use crate::types::{Context, Message, MessageContent, SystemMessage, Tool};

/// `contentText(content, "\n")`.
pub fn content_text(content: &MessageContent) -> String {
    content.text("\n")
}

/// `getSystemMessageText(message)`: content then non-null sections, blank parts dropped.
pub fn system_message_text(message: &SystemMessage) -> String {
    let mut parts = vec![content_text(&message.content)];
    for value in message.sections.iter().flat_map(Object::values) {
        if let Some(text) = value.as_str() {
            parts.push(text.to_owned());
        }
    }
    parts.retain(|p| !p.is_empty());
    parts.join("\n\n")
}

/// `renderSystemMessageUpdate(message)`.
pub fn render_system_message_update(message: &SystemMessage) -> String {
    let mut parts = Vec::new();
    let text = content_text(&message.content);
    if !text.is_empty() {
        parts.push(text);
    }
    for (name, value) in message.sections.iter().flat_map(Object::iter) {
        parts.push(match value.as_str() {
            Some(text) => format!("Updated system prompt section \"{name}\":\n\n{text}"),
            None => format!("Removed system prompt section \"{name}\"."),
        });
    }
    parts.join("\n\n")
}

/// `normalizeContext(context)`: fold `systemPrompt` and `tools` into a leading system message.
pub fn normalize_context(context: &Context) -> Vec<Message> {
    let has_prompt = context.system_prompt.as_deref().is_some_and(|p| !p.is_empty());
    let has_tools = context.tools.as_ref().is_some_and(|t| !t.is_empty());
    let mut messages = Vec::with_capacity(context.messages.len() + 1);
    if has_prompt || has_tools {
        messages.push(Message::System(SystemMessage {
            content: MessageContent::Text(context.system_prompt.clone().unwrap_or_default()),
            sections: None,
            tools_added: if has_tools { context.tools.clone() } else { None },
            tools_removed: None,
            timestamp: 0.0,
        }));
    }
    messages.extend(context.messages.iter().cloned());
    messages
}

/// `getInitialSystemMessage(messages)`.
pub fn initial_system_message(messages: &[Message]) -> Option<&SystemMessage> {
    match messages.first() {
        Some(Message::System(m)) => Some(m),
        _ => None,
    }
}

fn systems(messages: &[Message]) -> impl Iterator<Item = &SystemMessage> {
    messages.iter().filter_map(|m| match m {
        Message::System(s) => Some(s),
        _ => None,
    })
}

fn current_tools_of<'a>(messages: impl Iterator<Item = &'a SystemMessage>) -> Vec<Tool> {
    let mut tools: Vec<Tool> = Vec::new();
    for message in messages {
        for removed in message.tools_removed.iter().flatten() {
            tools.retain(|t| t.name != removed.name);
        }
        for added in message.tools_added.iter().flatten() {
            if let Some(existing) = tools.iter_mut().find(|t| t.name == added.name) {
                *existing = added.clone();
            } else {
                tools.push(added.clone());
            }
        }
    }
    tools
}

/// `getCurrentTools(messages)`: the tool set after every delta, in `Map` insertion order.
pub fn current_tools(messages: &[Message]) -> Vec<Tool> {
    current_tools_of(systems(messages))
}

/// `getDeclaredTools(messages)`: every definition ever declared, latest wins, first-declared order.
pub fn declared_tools(messages: &[Message]) -> Vec<Tool> {
    let mut tools: Vec<Tool> = Vec::new();
    for added in systems(messages).flat_map(|m| m.tools_added.iter().flatten()) {
        if let Some(existing) = tools.iter_mut().find(|t| t.name == added.name) {
            *existing = added.clone();
        } else {
            tools.push(added.clone());
        }
    }
    tools
}

/// `getCurrentSystemMessage(messages)`.
pub fn current_system_message(messages: &[Message]) -> Option<SystemMessage> {
    let mut content = Vec::new();
    // A `Map`: deleting and re-adding a name moves it to the end.
    let mut sections: Vec<(String, String)> = Vec::new();
    let mut timestamp = None;
    for message in systems(messages) {
        timestamp.get_or_insert(message.timestamp);
        let text = content_text(&message.content);
        if !text.is_empty() {
            content.push(text);
        }
        for (name, value) in message.sections.iter().flat_map(Object::iter) {
            match value.as_str() {
                None => sections.retain(|(n, _)| n != name),
                Some(text) => {
                    if let Some(slot) = sections.iter_mut().find(|(n, _)| n == name) {
                        slot.1 = text.to_owned();
                    } else {
                        sections.push((name.clone(), text.to_owned()));
                    }
                }
            }
        }
    }
    let tools = current_tools(messages);
    if timestamp.is_none() && tools.is_empty() {
        return None;
    }
    Some(SystemMessage {
        content: MessageContent::Text(content.join("\n\n")),
        sections: (!sections.is_empty())
            .then(|| sections.into_iter().map(|(k, v)| (k, Value::from(v))).collect::<Object>()),
        tools_added: (!tools.is_empty()).then_some(tools),
        tools_removed: None,
        timestamp: timestamp.unwrap_or(0.0),
    })
}

/// `collapseSystemMessages(context)`.
pub fn collapse_system_messages(messages: &[Message]) -> Vec<Message> {
    let head = current_system_message(messages);
    let mut out: Vec<Message> = head.into_iter().map(Message::System).collect();
    out.extend(messages.iter().filter(|m| !matches!(m, Message::System(_))).cloned());
    out
}

/// `resolveTranscript(context, supportsMidConvoSystemMessages)`.
pub fn resolve_transcript(messages: &[Message], supports_mid_convo_system_messages: bool) -> Vec<Message> {
    if supports_mid_convo_system_messages { messages.to_vec() } else { collapse_system_messages(messages) }
}

/// How a transport expresses tool changes (`resolveTranscriptTools` support argument).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSupport {
    None,
    Additions,
    Changes,
}

/// `resolveTranscriptTools` result.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptTools {
    pub request_tools: Vec<Tool>,
    pub folded_system_messages: usize,
}

fn last_non_additive_tool_change(system_messages: &[&SystemMessage]) -> Option<usize> {
    let mut declared: Vec<&str> = Vec::new();
    let mut last = None;
    for (index, message) in system_messages.iter().enumerate() {
        if message.tools_removed.as_ref().is_some_and(|r| !r.is_empty()) {
            last = Some(index);
        }
        for tool in message.tools_added.iter().flatten() {
            if declared.contains(&tool.name.as_str()) {
                last = Some(index);
            }
            declared.push(&tool.name);
        }
    }
    last
}

/// `resolveTranscriptTools(messages, support)`.
pub fn resolve_transcript_tools(messages: &[Message], support: ToolSupport) -> TranscriptTools {
    let system_messages: Vec<&SystemMessage> = systems(messages).collect();
    match support {
        ToolSupport::None => TranscriptTools {
            request_tools: current_tools_of(system_messages.iter().copied()),
            folded_system_messages: system_messages.len(),
        },
        ToolSupport::Changes => TranscriptTools { request_tools: Vec::new(), folded_system_messages: 0 },
        ToolSupport::Additions => {
            let leading = usize::from(initial_system_message(messages).is_some());
            let folded = leading.max(last_non_additive_tool_change(&system_messages).map_or(0, |i| i + 1));
            TranscriptTools {
                request_tools: current_tools_of(system_messages[..folded.min(system_messages.len())].iter().copied()),
                folded_system_messages: folded,
            }
        }
    }
}
