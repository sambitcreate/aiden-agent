//! port-of: main/services/bot-runtime/bot-claim-check.test.ts

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_bot_runtime::bot_claim_check::{check_bot_turn_claims, latest_bot_turn, unverified_routine_line};
use aiden_bot_runtime::bot_input_entry::{BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND};
use aiden_bot_runtime::durable_harness::{
    ASSISTANT_ENTRY_KIND, DurableError, EntryPage, EntryRecord, EntryScanOrder, TOOL_RESULT_ENTRY_KIND,
};
use aiden_bot_runtime::live_projection::{
    BotEntryPageReader, BotProjectedToolCall, BotToolResultStatus, BotTranscriptEntry, project_bot_transcript,
    project_newest_bot_turn_entries,
};
use serde_json::{Value, json};

fn is_connector(name: &str) -> bool {
    name == "gmail_send_email"
}

fn turn(status: BotToolResultStatus, reply: &str, earlier: Vec<BotTranscriptEntry>) -> Vec<BotTranscriptEntry> {
    let mut entries = earlier;
    entries.push(BotTranscriptEntry::Routine {
        id: "u2".to_owned(),
        label: "Inbox".to_owned(),
        text: "Email Sam the totals.".to_owned(),
        at: None,
    });
    entries.push(BotTranscriptEntry::Assistant {
        id: "a1".to_owned(),
        text: String::new(),
        tool_calls: vec![BotProjectedToolCall { id: "call-1".to_owned(), name: "gmail_send_email".to_owned() }],
        stop_reason: "toolUse".to_owned(),
        at: None,
    });
    entries.push(BotTranscriptEntry::ToolResult {
        id: "r1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        tool_name: "gmail_send_email".to_owned(),
        is_error: status == BotToolResultStatus::Failed,
        status,
        at: None,
    });
    entries.push(BotTranscriptEntry::Assistant {
        id: "a2".to_owned(),
        text: reply.to_owned(),
        tool_calls: Vec::new(),
        stop_reason: "stop".to_owned(),
        at: None,
    });
    entries
}

/// ts: flags a "Done" reply when the send tool failed
#[test]
fn flags_a_done_reply_when_the_send_tool_failed() {
    let result = check_bot_turn_claims(
        &turn(BotToolResultStatus::Failed, "Done. Sam has the totals.", vec![]),
        Some(&is_connector),
    )
    .expect("should flag");
    assert_eq!(result.tool_names, vec!["gmail_send_email"]);
    assert_eq!(result.claim_check.step_ids, vec!["r1"]);
}

/// ts: does not flag when the matching step succeeded
#[test]
fn does_not_flag_when_the_matching_step_succeeded() {
    assert_eq!(
        check_bot_turn_claims(&turn(BotToolResultStatus::Ok, "Done. Sam has the totals.", vec![]), Some(&is_connector)),
        None
    );
}

/// ts: only reads the run's own steps
#[test]
fn only_reads_the_runs_own_steps() {
    let earlier = vec![
        BotTranscriptEntry::User { id: "u1".to_owned(), text: "Send it".to_owned(), image_count: 0, at: None },
        BotTranscriptEntry::ToolResult {
            id: "r0".to_owned(),
            tool_call_id: "call-0".to_owned(),
            tool_name: "gmail_send_email".to_owned(),
            is_error: true,
            status: BotToolResultStatus::Failed,
            at: None,
        },
    ];
    let entries = turn(BotToolResultStatus::Ok, "Done, I sent it.", earlier.clone());
    assert_eq!(check_bot_turn_claims(&entries, Some(&is_connector)), None);
    let entries2 = turn(BotToolResultStatus::Ok, "x", earlier);
    let newest = latest_bot_turn(&entries2);
    assert!(matches!(newest.first(), Some(BotTranscriptEntry::Assistant { id, .. }) if id == "a1"));
}

/// ts: the fixed line names the failed step
#[test]
fn the_fixed_line_names_the_failed_step() {
    assert_eq!(
        unverified_routine_line(&["gmail_send_email"]),
        "One step didn't work: gmail_send_email. Check the chat."
    );
}

struct PagedRecords {
    records: Vec<EntryRecord>,
    entries_read: AtomicUsize,
}

impl PagedRecords {
    fn new(records: Vec<EntryRecord>) -> Self {
        Self { records, entries_read: AtomicUsize::new(0) }
    }

    fn entries_read(&self) -> usize {
        self.entries_read.load(Ordering::SeqCst)
    }

    fn active_context(&self) -> Vec<EntryRecord> {
        if let Some((head_idx, marker)) = self.records.iter().enumerate().rev().find(|(_, r)| r.head.is_some()) {
            let min_id = marker.head.unwrap();
            let mut out = vec![marker.clone()];
            for (idx, r) in self.records.iter().enumerate() {
                if idx != head_idx && r.head.is_none() && r.id >= min_id {
                    out.push(r.clone());
                }
            }
            out
        } else {
            self.records.clone()
        }
    }
}

impl BotEntryPageReader for PagedRecords {
    fn scan_entries(
        &self,
        order: EntryScanOrder,
        limit: usize,
        cursor: Option<u64>,
    ) -> Pin<Box<dyn Future<Output = Result<EntryPage, DurableError>> + Send>> {
        let mut ordered = self.records.clone();
        if order == EntryScanOrder::Descending {
            ordered.reverse();
        }
        let start = match cursor {
            None => Some(0),
            Some(c) => ordered.iter().position(|r| match order {
                EntryScanOrder::Descending => r.id < c,
                EntryScanOrder::Ascending => r.id > c,
            }),
        };
        let Some(start_idx) = start else {
            return Box::pin(async { Ok(EntryPage { items: Vec::new(), next: None }) });
        };
        let end = (start_idx + limit).min(ordered.len());
        let items = ordered[start_idx..end].to_vec();
        self.entries_read.fetch_add(items.len(), Ordering::SeqCst);
        let next = if end < ordered.len() { items.last().map(|r| r.id) } else { None };
        Box::pin(async move { Ok(EntryPage { items, next }) })
    }
}

fn input_entry(id: u64, text: &str, kind: &str) -> EntryRecord {
    EntryRecord {
        id,
        conversation_id: "root".to_owned(),
        kind: kind.to_owned(),
        head: None,
        data: None,
        model: vec![json!({
            "role": "user",
            "content": [{ "type": "text", "text": text }],
            "timestamp": id * 10,
        })],
        created_at: (id * 10) as i64,
    }
}

fn assistant_entry(id: u64, text: &str, stop_reason: &str, tool_calls: Vec<Value>) -> EntryRecord {
    let mut content = tool_calls;
    if !text.is_empty() {
        content.push(json!({ "type": "text", "text": text }));
    }
    EntryRecord {
        id,
        conversation_id: "root".to_owned(),
        kind: ASSISTANT_ENTRY_KIND.to_owned(),
        head: None,
        data: None,
        model: vec![json!({
            "role": "assistant",
            "stopReason": stop_reason,
            "timestamp": id * 10,
            "content": content,
        })],
        created_at: (id * 10) as i64,
    }
}

fn tool_result_entry(id: u64, tool_call_id: &str, tool_name: &str, is_error: bool) -> EntryRecord {
    EntryRecord {
        id,
        conversation_id: "root".to_owned(),
        kind: TOOL_RESULT_ENTRY_KIND.to_owned(),
        head: None,
        data: Some(json!({
            "diagnostics": if is_error { vec![json!({ "severity": "error", "code": "failed", "message": "boom" })] } else { vec![] }
        })),
        model: vec![json!({
            "role": "toolResult",
            "toolCallId": tool_call_id,
            "toolName": tool_name,
            "isError": is_error,
            "content": [{ "type": "text", "text": if is_error { "error" } else { "ok" } }],
            "timestamp": id * 10,
        })],
        created_at: (id * 10) as i64,
    }
}

fn routine_notice(id: u64, label: &str) -> EntryRecord {
    EntryRecord {
        id,
        conversation_id: "root".to_owned(),
        kind: "aiden.bot-notice".to_owned(),
        head: None,
        data: Some(json!({ "notice": "routine", "label": label, "requestId": format!("routine:{id}") })),
        model: Vec::new(),
        created_at: (id * 10) as i64,
    }
}

/// ts: projectNewestBotTurnEntries matches full-transcript claim checks across typed person/routine inputs, silent turns, and resets while paging only newest-turn entries
#[tokio::test]
async fn project_newest_bot_turn_entries_matches_full_transcript_claim_checks_across_typed_inputs_silent_turns_and_resets()
 {
    let mut history = vec![
        input_entry(1, "Send the old report", BOT_PERSON_INPUT_KIND),
        assistant_entry(
            2,
            "",
            "toolUse",
            vec![json!({ "type": "toolCall", "id": "old-call", "name": "gmail_send_email", "arguments": {} })],
        ),
        tool_result_entry(3, "old-call", "gmail_send_email", true),
        assistant_entry(4, "Done, sent the old report.", "stop", vec![]),
    ];
    let mut next_id = 5u64;
    for turn_idx in 0..200u64 {
        let kind = match turn_idx % 3 {
            0 => BOT_PERSON_INPUT_KIND,
            1 => BOT_ROUTINE_INPUT_KIND,
            _ => "pi.user",
        };
        if kind == BOT_ROUTINE_INPUT_KIND {
            history.push(routine_notice(next_id, &format!("Routine {turn_idx}")));
            next_id += 1;
        }
        history.push(input_entry(next_id, &format!("Question {turn_idx}"), kind));
        next_id += 1;
        history.push(assistant_entry(next_id, &format!("Answer {turn_idx}"), "stop", vec![]));
        next_id += 1;
    }

    // Case 1: Routine turn using BOT_ROUTINE_INPUT_KIND whose send tool failed.
    let mut failed_records = history.clone();
    failed_records.push(routine_notice(next_id, "Morning inbox"));
    next_id += 1;
    failed_records.push(input_entry(next_id, "Email Sam the totals.", BOT_ROUTINE_INPUT_KIND));
    next_id += 1;
    failed_records.push(assistant_entry(
        next_id,
        "",
        "toolUse",
        vec![json!({ "type": "toolCall", "id": "call-now", "name": "gmail_send_email", "arguments": {} })],
    ));
    next_id += 1;
    let failed_step_id = next_id.to_string();
    failed_records.push(tool_result_entry(next_id, "call-now", "gmail_send_email", true));
    failed_records.push(assistant_entry(next_id + 1, "Done. Sam has the totals.", "stop", vec![]));

    let failed_conv = PagedRecords::new(failed_records.clone());
    let sliced_failed =
        check_bot_turn_claims(&project_newest_bot_turn_entries(&failed_conv, 3).await.unwrap(), Some(&is_connector));
    let full_failed =
        check_bot_turn_claims(&project_bot_transcript(&failed_conv.active_context()), Some(&is_connector));
    assert_eq!(sliced_failed, full_failed);
    assert_eq!(sliced_failed.as_ref().unwrap().tool_names, vec!["gmail_send_email"]);
    assert_eq!(sliced_failed.as_ref().unwrap().claim_check.step_ids, vec![failed_step_id]);
    assert!(failed_conv.entries_read() <= 9, "read {}", failed_conv.entries_read());

    // Case 2: Person turn whose send tool succeeded.
    let mut ok_records = history.clone();
    ok_records.push(input_entry(700, "Email Sam the totals.", BOT_PERSON_INPUT_KIND));
    ok_records.push(assistant_entry(
        701,
        "",
        "toolUse",
        vec![json!({ "type": "toolCall", "id": "call-ok", "name": "gmail_send_email", "arguments": {} })],
    ));
    ok_records.push(tool_result_entry(702, "call-ok", "gmail_send_email", false));
    ok_records.push(assistant_entry(703, "Done. Sam has the totals.", "stop", vec![]));
    let ok_conv = PagedRecords::new(ok_records);
    let sliced_ok =
        check_bot_turn_claims(&project_newest_bot_turn_entries(&ok_conv, 3).await.unwrap(), Some(&is_connector));
    let full_ok = check_bot_turn_claims(&project_bot_transcript(&ok_conv.active_context()), Some(&is_connector));
    assert_eq!(sliced_ok, None);
    assert_eq!(sliced_ok, full_ok);
    assert!(ok_conv.entries_read() <= 9, "read {}", ok_conv.entries_read());

    // Case 3: Silent BOT_ROUTINE_INPUT_KIND turn following a failed BOT_PERSON_INPUT_KIND turn.
    let mut silent_records = history.clone();
    silent_records.push(input_entry(800, "Email Dana the invite.", BOT_PERSON_INPUT_KIND));
    silent_records.push(assistant_entry(
        801,
        "",
        "toolUse",
        vec![json!({ "type": "toolCall", "id": "call-dana", "name": "gmail_send_email", "arguments": {} })],
    ));
    silent_records.push(tool_result_entry(802, "call-dana", "gmail_send_email", true));
    silent_records.push(assistant_entry(803, "Done, I emailed Dana.", "stop", vec![]));
    silent_records.push(routine_notice(804, "Quiet check"));
    silent_records.push(input_entry(805, "Anything urgent?", BOT_ROUTINE_INPUT_KIND));
    silent_records.push(assistant_entry(806, "[SILENT]", "stop", vec![]));
    let silent_conv = PagedRecords::new(silent_records);
    let sliced_silent =
        check_bot_turn_claims(&project_newest_bot_turn_entries(&silent_conv, 3).await.unwrap(), Some(&is_connector));
    let full_silent =
        check_bot_turn_claims(&project_bot_transcript(&silent_conv.active_context()), Some(&is_connector));
    assert_eq!(sliced_silent, full_silent);
    assert_eq!(sliced_silent.as_ref().unwrap().claim_check.step_ids, vec!["802"]);
    assert!(silent_conv.entries_read() <= 12, "read {}", silent_conv.entries_read());

    // Case 4: Session reset head marker hides pre-reset failed turns.
    let mut reset_records = failed_records;
    reset_records.push(EntryRecord {
        id: 900,
        conversation_id: "root".to_owned(),
        kind: "pi.reset".to_owned(),
        head: Some(901),
        data: None,
        model: Vec::new(),
        created_at: 9000,
    });
    reset_records.push(EntryRecord {
        id: 901,
        conversation_id: "root".to_owned(),
        kind: "aiden.bot-notice".to_owned(),
        head: None,
        data: Some(json!({ "notice": "session_reset", "requestId": "reset:1" })),
        model: Vec::new(),
        created_at: 9010,
    });
    let reset_conv = PagedRecords::new(reset_records);
    let sliced_reset =
        check_bot_turn_claims(&project_newest_bot_turn_entries(&reset_conv, 3).await.unwrap(), Some(&is_connector));
    let full_reset = check_bot_turn_claims(&project_bot_transcript(&reset_conv.active_context()), Some(&is_connector));
    assert_eq!(sliced_reset, None);
    assert_eq!(sliced_reset, full_reset);
    assert!(reset_conv.entries_read() <= 6, "read {}", reset_conv.entries_read());
}
