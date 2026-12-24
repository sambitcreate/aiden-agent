//! `mcp-groups.json`: the live stdio MCP process groups a forced stop may need to end.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_mcp::coalesce::Coalesced;
use aiden_mcp::transport::{WatchHandle, mcp_process_group_records, watch_mcp_process_group_records};
use serde::{Deserialize, Serialize};

use super::{MCP_GROUPS, RecordedMcpGroup, RecordedMcpGroupSurvivor, SERVE_LOCK, atomic_json, serve_owner};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpGroupsFile {
    pid: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    #[serde(default)]
    groups: Vec<i32>,
    #[serde(default)]
    group_records: Vec<RecordedMcpGroup>,
}

/// `mcp-groups.json`, kept beside `owner.json` while the lease is held.
struct McpGroupLedger {
    agent_dir: PathBuf,
    writes: Coalesced<Result<(), String>>,
    /// Held across a write, so [`McpGroupRecording::stop`] outlives the last one.
    accepting: Mutex<bool>,
}

impl McpGroupLedger {
    /// Writes the groups that are live when the write begins; changes made together share one
    /// fsync and rename. Returns once they are on disk.
    fn publish(&self) -> Result<(), String> {
        self.writes.run(|| {
            let accepting = self.accepting.lock().unwrap_or_else(PoisonError::into_inner);
            let lock = self.agent_dir.join(SERVE_LOCK);
            // Never recreate a lease directory that was already released.
            if !*accepting || !lock.exists() {
                return Ok(());
            }
            let my_pid = i64::from(std::process::id());
            let owner = serve_owner(&self.agent_dir);
            let token = owner.and_then(|o| if o.pid == Some(my_pid) { o.token } else { None });
            let records = mcp_process_group_records();
            let groups: Vec<i32> = records.iter().map(|r| r.pgid).collect();
            let group_records: Vec<RecordedMcpGroup> = records
                .into_iter()
                .map(|r| RecordedMcpGroup {
                    pgid: r.pgid,
                    leader_start_id: r.leader_start_id,
                    survivors: r
                        .survivors
                        .into_iter()
                        .map(|s| RecordedMcpGroupSurvivor { pid: s.pid, start_id: s.start_id })
                        .collect(),
                })
                .collect();
            atomic_json(&lock.join(MCP_GROUPS), &McpGroupsFile { pid: my_pid, token, groups, group_records })
        })
    }
}

/// A running [`record_serve_mcp_groups`].
pub struct McpGroupRecording {
    watch: WatchHandle,
    ledger: Arc<McpGroupLedger>,
}

impl McpGroupRecording {
    /// Writes the groups still live, then ends recording: once this returns nothing touches the
    /// lease directory again, so the lease may be released. Blocks on the disk.
    ///
    /// # Errors
    /// Returns the last write's failure.
    pub fn stop(self) -> Result<(), String> {
        self.watch.stop();
        let flushed = self.ledger.publish();
        *self.ledger.accepting.lock().unwrap_or_else(PoisonError::into_inner) = false;
        flushed
    }
}

/// Publishes live stdio MCP process groups beside `owner.json` (`recordServeMcpGroups`).
pub fn record_serve_mcp_groups(agent_dir: &Path) -> McpGroupRecording {
    let ledger = Arc::new(McpGroupLedger {
        agent_dir: agent_dir.to_path_buf(),
        writes: Coalesced::new(),
        accepting: Mutex::new(true),
    });
    let writer = Arc::clone(&ledger);
    let watch = watch_mcp_process_group_records(move |_| {
        // Best effort: a failed write costs a forced stop its record, never the MCP server.
        writer.publish().ok();
    });
    McpGroupRecording { watch, ledger }
}
