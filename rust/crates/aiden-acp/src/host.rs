//! Per-generation host services and registry for ACP turns (`main/services/acp/host.ts`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_json::{Object as Map, Value};
use aiden_pi_ai::Tool;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::client_files::AcpRoot;
use crate::errors::AcpHarnessError;
use crate::harness::{AcpHostPermission, AcpQuestion};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpApprovalOutcome {
    AllowOnce,
    AllowAlways,
    Reject,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpApprovalKind {
    Command,
    FileChange,
    FileRead,
    Fetch,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpFileChangeKind {
    Delete,
    Move,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpApprovalRequest {
    pub tool_call_id: String,
    pub activity_id: Option<String>,
    pub kind: AcpApprovalKind,
    pub file_change: Option<AcpFileChangeKind>,
    pub title: String,
    pub paths: Vec<String>,
    pub warning: Option<String>,
    pub offers_always: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpActivityTerminalStatus {
    Completed,
    Failed,
    Blocked,
    Cancelled,
}

#[async_trait]
pub trait AcpTurnHost: Send + Sync {
    fn chat_id(&self) -> &str;
    fn cwd(&self) -> &str;
    fn roots(&self) -> Vec<AcpRoot>;
    fn permission(&self) -> AcpHostPermission;
    async fn request_approval(
        &self,
        request: AcpApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<AcpApprovalOutcome, AcpHarnessError>;

    async fn ask_question(&self, _question: AcpQuestion, _cancel: CancellationToken) -> Option<String> {
        None
    }

    fn supports_questions(&self) -> bool {
        false
    }

    fn activity_started(&self, id: &str, tool_name: &str, args: Map);
    fn activity_running(&self, id: &str);
    fn activity_finished(&self, id: &str, status: AcpActivityTerminalStatus, details: Option<Value>);

    fn bridgeable_tools(&self, tools: &[Tool]) -> Vec<Tool>;

    /// The agent went away from this call of an Aiden tool, which it had already made: whatever
    /// still waits for the person on its behalf (an approval card) must end.
    fn bridged_call_dropped(&self, _tool_call_id: &str) {}

    fn notice(&self, _text: &str) {}
    fn on_file_write(&self, _absolute_path: &str, _before: Option<&str>, _after: &str) {}
}

#[derive(Default, Clone)]
pub struct AcpHostRegistry {
    hosts: Arc<Mutex<HashMap<String, Arc<dyn AcpTurnHost>>>>,
}

pub struct AcpHostRegistration {
    hosts: Arc<Mutex<HashMap<String, Arc<dyn AcpTurnHost>>>>,
    chat_id: String,
    host: Arc<dyn AcpTurnHost>,
}

impl AcpHostRegistration {
    pub fn unregister(self) {
        drop(self);
    }
}

impl Drop for AcpHostRegistration {
    fn drop(&mut self) {
        let mut map = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(current) = map.get(&self.chat_id)
            && Arc::ptr_eq(current, &self.host)
        {
            map.remove(&self.chat_id);
        }
    }
}

impl AcpHostRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, host: Arc<dyn AcpTurnHost>) -> AcpHostRegistration {
        let chat_id = host.chat_id().to_owned();
        self.hosts.lock().unwrap_or_else(|e| e.into_inner()).insert(chat_id.clone(), Arc::clone(&host));
        AcpHostRegistration { hosts: Arc::clone(&self.hosts), chat_id, host }
    }

    pub fn get(&self, chat_id: Option<&str>) -> Option<Arc<dyn AcpTurnHost>> {
        let id = chat_id?;
        self.hosts.lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned()
    }
}
