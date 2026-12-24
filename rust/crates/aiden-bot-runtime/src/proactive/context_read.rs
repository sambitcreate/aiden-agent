//! What a Bot's conversation has already read, for the Auto approval judge.

use std::future::Future;

use serde_json::Value;

use crate::bot_tool_assembly::{BotAssemblyCall, bot_history_tool_taints};
use crate::durable_harness::DurableConversation;
use crate::proactive::tools::entry_brings_outside_content;

/// One page of a context tool-name scan (`ContextEntryScan`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContextToolScanPage {
    /// Entries in order.
    pub items: Vec<ContextToolEntry>,
    /// Cursor of the next page.
    pub next: Option<u64>,
}

/// One entry the tool-name scan reads.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextToolEntry {
    /// Entry id.
    pub id: u64,
    /// The model messages, as committed JSON.
    pub model: Vec<Value>,
}

/// A scan mark: the last entry read and every tool result name up to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextToolNamesMark {
    /// Last entry id read.
    pub through: Option<u64>,
    /// Tool names seen.
    pub names: Vec<String>,
}

/// `scanContextToolNames`: continue from `known` when its own entry is still there,
/// otherwise start over.
pub async fn scan_context_tool_names<F, Fut>(
    scan: F,
    known: Option<ContextToolNamesMark>,
) -> Result<ContextToolNamesMark, String>
where
    F: Fn(Option<u64>, Option<u64>) -> Fut,
    Fut: Future<Output = Result<ContextToolScanPage, String>>,
{
    let run = |mark: Option<ContextToolNamesMark>| {
        let scan = &scan;
        async move {
            let mut names: Vec<String> = Vec::new();
            if let Some(mark) = &mark {
                names.extend(mark.names.iter().cloned());
            }
            let mut through = mark.as_ref().and_then(|mark| mark.through);
            let mut cursor: Option<u64> = None;
            let mut first = true;
            loop {
                let page = scan(mark.as_ref().and_then(|mark| mark.through), cursor).await?;
                if first
                    && let Some(mark) = &mark
                    && let Some(through) = mark.through
                    && page.items.first().map(|entry| entry.id) != Some(through)
                {
                    return Ok::<Option<ContextToolNamesMark>, String>(None);
                }
                first = false;
                for entry in &page.items {
                    if let Some(mark) = &mark
                        && let Some(mark_through) = mark.through
                        && entry.id <= mark_through
                    {
                        continue;
                    }
                    for message in &entry.model {
                        if message.get("role").and_then(Value::as_str) == Some("toolResult")
                            && let Some(name) = message.get("toolName").and_then(Value::as_str)
                            && !names.iter().any(|existing| existing == name)
                        {
                            names.push(name.to_owned());
                        }
                    }
                    through = Some(entry.id);
                }
                cursor = page.next;
                if cursor.is_none() {
                    break;
                }
            }
            Ok(Some(ContextToolNamesMark { through, names }))
        }
    };
    if let Some(mark) = known.clone()
        && let Some(found) = run(Some(mark)).await?
    {
        return Ok(found);
    }
    let fresh = run(None).await?.unwrap_or(ContextToolNamesMark { through: None, names: Vec::new() });
    Ok(fresh)
}

/// Whether any input of the conversation is somebody else's words: another Bot, a peer, a desktop chat
/// or an event.
pub(crate) fn conversation_outside_input(conversation: &DurableConversation) -> Result<bool, String> {
    Ok(conversation.all_entries().map_err(|error| error.to_string())?.iter().any(entry_brings_outside_content))
}

/// `runReadOutside`: whether the conversation read anything the person didn't write. Unlike main, which
/// looks only at tool names, another's input counts too. What can't be read counts as outside.
pub(crate) async fn run_read_outside(call: &BotAssemblyCall) -> bool {
    let (Some(names), Some(outside_input)) = (&call.context_tool_names, &call.outside_input) else { return true };
    match names().await {
        Ok(names) if !names.iter().any(|name| bot_history_tool_taints(name)) => outside_input().await.unwrap_or(true),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn anything_but_a_clean_read_of_both_counts_as_outside() {
        type Read<T> = Option<Result<T, String>>;
        let read = async |names: Read<&'static str>, input: Read<bool>| {
            let mut call = BotAssemblyCall::new("call", json!({}));
            call.context_tool_names = names.map(|names| -> crate::bot_tool_assembly::BotAsyncStringList {
                let names = names.map(|name| vec![name.to_owned()]);
                Arc::new(move || Box::pin(std::future::ready(names.clone())))
            });
            call.outside_input = input.map(|input| -> crate::bot_tool_assembly::BotAsyncBool {
                Arc::new(move || Box::pin(std::future::ready(input.clone())))
            });
            run_read_outside(&call).await
        };
        assert!(!read(Some(Ok("bot_memory")), Some(Ok(false))).await);
        assert!(read(Some(Ok("web_fetch")), Some(Ok(false))).await);
        assert!(read(Some(Ok("bot_memory")), Some(Ok(true))).await, "somebody else's words");
        assert!(read(Some(Ok("bot_memory")), Some(Err("closed".to_owned()))).await);
        assert!(read(Some(Err("closed".to_owned())), Some(Ok(false))).await);
        assert!(read(None, Some(Ok(false))).await);
        assert!(read(Some(Ok("bot_memory")), None).await);
    }
}
