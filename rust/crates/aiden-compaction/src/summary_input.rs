//! `compactMessagesForLlmSummary` (`main/services/pi-compaction-core.ts`): a summary request
//! writes out assistant reasoning and tool arguments in full, so one long reasoning or file-write
//! step could fill it. The summary's own copy drops the reasoning and bounds the arguments; the
//! journal and the kept tail never change.

use std::collections::HashSet;

use aiden_agent_core::AgentMessage;
use aiden_json::{Object, Value};
use aiden_pi_ai::Content;

const ARG_MAX_CHARS: i64 = 2_000;
const ARGS_TOTAL_BUDGET_CHARS: i64 = 4_000;
const ARG_MAX_DEPTH: usize = 8;
const SHORT_SCALAR_MAX_CHARS: i64 = 160;
const RESERVED_SCALARS_MAX_CHARS: i64 = 1_000;
const PRIORITY_KEYS: [&str; 7] = ["path", "file", "filePath", "command", "url", "name", "id"];

fn js_len(text: &str) -> i64 {
    text.encode_utf16().count() as i64
}

/// `clipSummaryToolArgString`: the start and the end, with a note between them.
fn clip(text: &str, max_chars: i64) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let max = max_chars.max(0) as usize;
    let half = max / 2;
    format!(
        "{}\n[... {} characters omitted ...]\n{}",
        String::from_utf16_lossy(&units[..half]),
        units.len() - max,
        String::from_utf16_lossy(&units[units.len() - half..]),
    )
}

/// The characters a short scalar costs, or `None` for a value that is not one.
fn short_scalar_chars(value: &Value) -> Option<i64> {
    match value {
        Value::Null => Some(4),
        Value::Bool(value) => Some(if *value { 4 } else { 5 }),
        Value::Number(_) => Some(js_len(&aiden_json::to_string(value))),
        _ => value.as_str().map(js_len).filter(|len| *len <= SHORT_SCALAR_MAX_CHARS).map(|len| len + 2),
    }
}

/// One tool call's arguments while they are bounded.
struct Bounder {
    remaining: i64,
}

impl Bounder {
    /// `boundSummaryToolArgValue`: the smaller stand-in, or `None` when the value stays as it is.
    fn bound(&mut self, value: &Value, depth: usize) -> Option<Value> {
        if depth > ARG_MAX_DEPTH {
            self.remaining -= 26;
            return Some("[nested content omitted]".into());
        }
        match value {
            Value::Array(items) => self.bound_array(items, depth),
            Value::Object(object) => self.bound_object(object, depth).map(Value::Object),
            _ => {
                let Some(text) = value.as_str() else {
                    self.remaining -= short_scalar_chars(value).unwrap_or(16);
                    return None;
                };
                let allowed = ARG_MAX_CHARS.min(self.remaining.max(64));
                if js_len(text) <= allowed {
                    self.remaining -= js_len(text) + 2;
                    return None;
                }
                let clipped = clip(text, allowed);
                self.remaining -= js_len(&clipped) + 2;
                Some(clipped.into())
            }
        }
    }

    fn bound_array(&mut self, items: &[Value], depth: usize) -> Option<Value> {
        self.remaining -= 2;
        let mut changed = false;
        let mut next = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if self.remaining <= 0 {
                let omitted = items.len() - index;
                let noun = if omitted == 1 { "item" } else { "items" };
                next.push(format!("[... {omitted} more {noun} omitted ...]").into());
                changed = true;
                break;
            }
            let bounded = self.bound(item, depth + 1);
            changed |= bounded.is_some();
            next.push(bounded.unwrap_or_else(|| item.clone()));
            self.remaining -= 2;
        }
        changed.then_some(Value::Array(next))
    }

    /// Room for short scalar arguments (`path` and the like first), so a large sibling or
    /// thousands of other keys never push them out.
    fn reserve_scalars<'a>(&mut self, object: &'a Object) -> HashSet<&'a str> {
        let mut reserved = HashSet::new();
        let mut cap = RESERVED_SCALARS_MAX_CHARS.min((self.remaining / 2).max(0));
        for priority in [true, false] {
            for (key, item) in object.iter() {
                if !priority && cap < 10 {
                    break;
                }
                if (priority && !PRIORITY_KEYS.contains(&key.as_str())) || reserved.contains(key.as_str()) {
                    continue;
                }
                let Some(cost) = short_scalar_chars(item).map(|chars| js_len(key) + 4 + chars) else { continue };
                if cost <= cap && cost <= self.remaining {
                    reserved.insert(key.as_str());
                    cap -= cost;
                    self.remaining -= cost;
                }
            }
        }
        reserved
    }

    fn bound_object(&mut self, object: &Object, depth: usize) -> Option<Object> {
        self.remaining -= 2;
        let reserved = if depth == 0 { self.reserve_scalars(object) } else { HashSet::new() };
        let mut changed = false;
        let mut omitted = 0usize;
        let mut next = Object::new();
        for (key, item) in object.iter() {
            if reserved.contains(key.as_str()) {
                next.insert(key.as_str(), item.clone());
                continue;
            }
            if self.remaining <= 0 {
                omitted += 1;
                continue;
            }
            self.remaining -= js_len(key) + 4;
            let bounded = self.bound(item, depth + 1);
            changed |= bounded.is_some();
            next.insert(key.as_str(), bounded.unwrap_or_else(|| item.clone()));
        }
        if omitted > 0 {
            let noun = if omitted == 1 { "key" } else { "keys" };
            next.insert(free_marker_key(object), format!("[{omitted} more {noun} omitted]").into());
            changed = true;
        }
        changed.then_some(next)
    }
}

/// A key for the omission note that the arguments do not use themselves.
fn free_marker_key(object: &Object) -> String {
    ["...".to_owned(), "__omitted__".to_owned()]
        .into_iter()
        .chain((1..).map(|suffix| format!("__omitted_{suffix}__")))
        .find(|key| object.get(key).is_none())
        .unwrap_or_default()
}

/// `compactMessagesForLlmSummary`.
pub fn compact_messages_for_llm_summary(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    messages
        .iter()
        .map(|message| {
            let AgentMessage::Assistant(assistant) = message else { return message.clone() };
            let mut next = assistant.clone();
            next.content.retain(|part| !matches!(part, Content::Thinking(_)));
            for part in &mut next.content {
                if let Content::ToolCall(call) = part
                    && let Some(arguments) =
                        (Bounder { remaining: ARGS_TOTAL_BUDGET_CHARS }).bound_object(&call.arguments, 0)
                {
                    call.arguments = arguments;
                }
            }
            AgentMessage::Assistant(next)
        })
        .collect()
}
