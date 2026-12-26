//! A durable Bot's saved conversation as `bots session` and paired devices read it.

use aiden_bot_runtime::durable_harness::{
    DurableConversation, EntryRecord, EntryScanOrder, SYSTEM_ENTRY_KIND, SubmissionRecord,
};

use aiden_bot_runtime::live_projection::left_out_connectors;
use aiden_bots::open_work::provenance::entry_continues_turn;

use super::super::*;

/// How many entries are read at once.
const PAGE: usize = 500;

/// Every entry of `conversation`, oldest first.
pub(in crate::serve_startup) fn all_entries(conversation: &DurableConversation) -> Result<Vec<EntryRecord>, String> {
    let (mut entries, mut cursor) = (Vec::new(), None);
    loop {
        let page = conversation.entries(EntryScanOrder::Ascending, PAGE, cursor).map_err(|error| error.to_string())?;
        entries.extend(page.items);
        cursor = page.next;
        if cursor.is_none() {
            return Ok(entries);
        }
    }
}

/// The name of a message: the id it was sent with, or the one it got.
pub(in crate::serve_startup) fn name_of(submission: &SubmissionRecord) -> String {
    submission.request_id.clone().unwrap_or_else(|| submission.id.to_string())
}

/// The text and images of a message.
fn text_and_images(content: &Value) -> (String, Vec<Value>) {
    let Some(parts) = content.as_array() else {
        return (content.as_str().unwrap_or_default().to_owned(), Vec::new());
    };
    let texts: Vec<&str> = parts.iter().filter_map(|part| part["text"].as_str()).collect();
    let images = parts.iter().filter(|part| part["type"] == "image").cloned().collect();
    (texts.join("\n"), images)
}

fn shown_entry(entry: &EntryRecord, submission: Option<&SubmissionRecord>) -> Value {
    let mut shown = json!({ "id": entry.id.to_string(), "kind": entry.kind, "createdAt": entry.created_at });
    if let Some(submission) = submission {
        shown["submissionId"] = json!(name_of(submission));
        if let Some(request_id) = &submission.request_id {
            shown["requestId"] = json!(request_id);
        }
    }
    if let Some(data) = &entry.data {
        shown["data"] = data.clone();
    }
    let Some(message) = entry.model.first() else { return shown };
    let (text, images) = text_and_images(&message["content"]);
    shown["role"] = message["role"].clone();
    shown["content"] = json!(text);
    if !images.is_empty() {
        shown["attachments"] = json!(images);
    }
    let parts = message["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    let calls: Vec<Value> = parts
        .iter()
        .filter(|part| part["type"] == "toolCall")
        .map(|call| json!({ "id": call["id"], "name": call["name"], "arguments": call["arguments"] }))
        .collect();
    if !calls.is_empty() {
        shown["toolCalls"] = json!(calls);
    }
    // Its turn failed or was stopped. Why it failed never reaches a phone (`phone_view`).
    if let Some(reason @ ("error" | "aborted")) = message["stopReason"].as_str() {
        shown["stopReason"] = json!(reason);
        if let (true, Some(error)) = (reason == "error", message["errorMessage"].as_str()) {
            shown["errorMessage"] = json!(error);
        }
    }
    if message["role"] == "toolResult" {
        for key in ["toolCallId", "toolName", "isError"] {
            shown[key] = message[key].clone();
        }
    }
    shown
}

/// A message the Bot has not answered yet.
fn shown_input(submission: &SubmissionRecord, entry: Option<&EntryRecord>) -> Value {
    let placed = entry.and_then(|entry| entry.model.first()).map(|message| &message["content"]);
    let (text, images) = placed.or(submission.content.as_ref()).map(text_and_images).unwrap_or_default();
    let mut shown = json!({ "submissionId": name_of(submission), "text": text });
    if let Some(request_id) = &submission.request_id {
        shown["requestId"] = json!(request_id);
    }
    if !images.is_empty() {
        shown["attachments"] = json!(images);
    }
    if let Some(entry) = entry {
        shown["kind"] = json!(entry.kind);
        shown["createdAt"] = json!(entry.created_at);
        if let Some(data) = &entry.data {
            shown["data"] = data.clone();
        }
    }
    shown
}

impl CliBots {
    /// The durable session of `bot_id`, with whether it can take a message.
    pub async fn durable_session_snapshot(&self, bot_id: &str) -> Result<Value, String> {
        if self.get_bot(bot_id)?.is_none() || self.host.is_closing(bot_id) {
            return Err("This Bot no longer exists.".to_owned());
        }
        let conversation = self.bot_service.conversation(bot_id).await?;
        let pause = self.pauses.get(bot_id).map_err(|error| error.to_string())?;
        let pending = {
            let waiting = self.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner);
            waiting.values().filter(|wait| wait.prompt.bot_id == bot_id).min_by_key(|wait| wait.created_at).cloned()
        };
        // Reading a long conversation must not hold up the server.
        let bot_id = bot_id.to_owned();
        tokio::task::spawn_blocking(move || snapshot_of(&bot_id, &conversation, pause.as_ref(), pending.as_ref()))
            .await
            .map_err(|error| error.to_string())?
    }
}

/// A message whose turn only failed gives its place to the same message sent again, with what the turn
/// answered before a Stop hook made it go on. A turn that used tools stays.
fn leave_out_resent(entries: &mut Vec<EntryRecord>, resent: &HashSet<u64>) {
    let mut at = 0;
    while let Some(entry) = entries.get(at) {
        let failed = resent.contains(&entry.id).then(|| only_failed(&entries[at + 1..])).flatten();
        match failed {
            Some(reply) => drop(entries.drain(at..=at + 1 + reply)),
            None => at += 1,
        }
    }
}

/// Where the last failed reply is, when the turn that wrote `after` did nothing but answer and fail.
/// A turn leaves one failed reply for each time it asked the model again.
fn only_failed(after: &[EntryRecord]) -> Option<usize> {
    let mut failed = None;
    for (index, entry) in after.iter().enumerate() {
        // What only the model reads may stand between the message and its reply, and so may what the turn
        // went without.
        if entry.kind == SYSTEM_ENTRY_KIND || left_out_connectors(&entry.kind, entry.data.as_ref()).is_some() {
            continue;
        }
        let shown = shown_entry(entry, None);
        if shown["stopReason"] == "error" {
            failed = Some(index);
        } else if shown["role"] == "assistant" {
            if !shown["toolCalls"].is_null() {
                return None;
            }
            // An answer after a failure is the turn's own when it ends there.
            failed = None;
        } else if !by_hook(&shown) {
            break;
        }
    }
    failed
}

/// Whether a Stop hook wrote this message. It belongs to the turn of the message before it.
pub(super) fn by_hook(entry: &Value) -> bool {
    let said = entry["content"].as_str().unwrap_or_default();
    entry_continues_turn(entry["kind"].as_str().unwrap_or_default(), entry.get("data"), said)
}

fn snapshot_of(
    bot_id: &str,
    conversation: &DurableConversation,
    pause: Option<&aiden_bots::pause_store::BotPauseRecord>,
    pending: Option<&PendingBotApproval>,
) -> Result<Value, String> {
    let with_status = |status: &str| conversation.submissions_with_status(status).map_err(|error| error.to_string());
    let running = conversation.running_inputs();
    let (placed, queued) = (with_status("placed")?, with_status("queued")?);
    let (done, unanswered) = (with_status("done")?, with_status("unanswered")?);
    let mut entries = all_entries(conversation)?;
    let resent = conversation.resent_entries().map_err(|error| error.to_string())?;
    leave_out_resent(&mut entries, &resent);
    // The turn that runs or was cut short starts with its first message.
    let open = placed.first();
    let split = open
        .and_then(|input| input.entry)
        .and_then(|id| entries.iter().position(|entry| entry.id == id))
        .unwrap_or(entries.len());
    let sent: HashMap<u64, &SubmissionRecord> =
        [&placed, &done, &unanswered].into_iter().flatten().filter_map(|sent| Some((sent.entry?, sent))).collect();
    let shown = |entries: &[EntryRecord]| -> Vec<Value> {
        // What only the model reads is no part of the conversation.
        let entries = entries.iter().filter(|entry| entry.kind != SYSTEM_ENTRY_KIND);
        entries.map(|entry| shown_entry(entry, sent.get(&entry.id).copied())).collect()
    };
    let status = match (open, pending) {
        (Some(_), Some(_)) if !running.is_empty() => "waiting_approval",
        (Some(_), _) if !running.is_empty() => "running",
        (Some(_), _) => "interrupted",
        (None, _) => "idle",
    };
    let completed: Vec<&str> = done.iter().filter_map(|sent| sent.request_id.as_deref()).collect();
    let mut doc = json!({
        "version": 1,
        "botId": bot_id,
        "status": status,
        "state": if pause.is_some() { "unavailable" } else { status },
        "runningSubmission": null,
        "interruptedSubmission": null,
        "entries": shown(entries.get(..split).unwrap_or_default()),
        "completedRequestIds": completed,
    });
    if !queued.is_empty() {
        doc["queued"] = queued.iter().map(|input| shown_input(input, None)).collect();
    }
    if let Some(input) = open {
        let key = if running.is_empty() { "interruptedSubmission" } else { "runningSubmission" };
        doc[key] = json!(name_of(input));
        doc["runningInput"] = shown_input(input, entries.get(split));
        doc["runningEntries"] = json!(shown(entries.get(split + 1..).unwrap_or_default()));
    }
    if let (Some(pending), "waiting_approval") = (pending, status) {
        doc["pendingApproval"] = json!({ "waitId": pending.prompt.wait_id, "summary": pending.prompt.summary, "createdAt": pending.created_at });
    }
    if let Some(pause) = pause {
        doc["paused"] = json!({ "since": pause.since, "by": pause.by.as_str() });
    }
    Ok(doc)
}

#[cfg(test)]
mod tests;
