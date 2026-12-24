//! `pi.compaction` tasks and their status in `pi.live`.

use rusqlite::Connection;
use serde_json::{Value, json};

use super::commit::Commit;
use super::docs::{checkpoint, task, task_status};
use super::{COMPACTION_TASK, Names, id_of, text, unreadable};
use crate::durable_harness::{DurableError, DurableTaskRecord};

const COMPACTION_VERSION: i64 = 1;

impl Commit<'_> {
    pub(crate) fn create_compaction(&mut self, conversation: i64) -> Result<i64, DurableError> {
        let input = json!({ "reason": "manual" });
        let select = json!({ "phase": "select" });
        let id = self.create_task(conversation, COMPACTION_TASK, COMPACTION_VERSION, input, None, select)?;
        let mut live = self.live(conversation)?;
        let statuses = live.entry("compactions").or_insert_with(|| json!([]));
        let statuses = statuses.as_array_mut().ok_or_else(|| unreadable("pi.live"))?;
        statuses.push(json!({ "taskId": id, "trigger": "manual", "blocking": false, "attempt": 1 }));
        self.put_live(conversation, live)?;
        Ok(id)
    }

    /// Move a compaction to `status` (`pending`, `running` or `terminal`).
    pub(crate) fn set_compaction_status(&mut self, id: i64, status: &str) -> Result<(), DurableError> {
        let Some(record) = self.task(id)? else { return Ok(()) };
        if task_status(&record) == "terminal" {
            return Ok(());
        }
        if status != "terminal" {
            let saved = checkpoint(&record);
            return self.set_task_state(record, json!({ "status": status, "checkpoint": saved }));
        }
        let conversation = id_of(&record, "conversationId").ok_or_else(|| unreadable("a task"))?;
        self.end_task(conversation, id, &json!({ "status": "completed", "result": {} }))?;
        let mut live = self.live(conversation)?;
        if let Some(statuses) = live.get_mut("compactions").and_then(Value::as_array_mut) {
            statuses.retain(|status| status.get("taskId") != Some(&json!(id)));
            if statuses.is_empty() {
                live.shift_remove("compactions");
            }
            self.put_live(conversation, live)?;
        }
        Ok(())
    }
}

pub(crate) fn compaction(conn: &Connection, names: &Names, id: i64) -> Result<Option<DurableTaskRecord>, DurableError> {
    let Some(task) = task(conn, id)?.filter(|task| text(task, "kind") == Some(COMPACTION_TASK)) else {
        return Ok(None);
    };
    Ok(Some(DurableTaskRecord {
        id: id.unsigned_abs(),
        conversation_id: names.name(id_of(&task, "conversationId").unwrap_or_default()),
        status: task_status(&task).to_owned(),
        abort_requested: task.get("abortRequested") == Some(&json!(true)),
    }))
}
