//! Adapt an attended desktop generation to the ACP host contract (`main/services/acp/generation-host.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_composer_core::ask_user_question::{
    AskUserQuestion, AskUserQuestionAnswer, AskUserQuestionOption, AskUserQuestionResponse,
};
use aiden_core::{Clock, SystemClock};
pub use aiden_design_canvas::canvas_store::written_pages::{
    RouteWrittenFileSinks, pages_written_in_chat, route_written_file, written_file_path, written_page_path,
};
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::{Object as Map, Value, json};
use aiden_pi_ai::Tool;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::activity::relative_display_path;
use crate::client_files::{AcpRoot, AcpRootIdentity};
use crate::errors::AcpHarnessError;
use crate::harness::{AcpHostPermission, AcpQuestion};
use crate::host::{
    AcpActivityTerminalStatus, AcpApprovalKind, AcpApprovalOutcome, AcpApprovalRequest, AcpFileChangeKind, AcpTurnHost,
};

pub const AGENT_DUPLICATED_TOOL_NAMES: [&str; 7] =
    ["read_file", "list_dir", "glob", "grep", "write_file", "edit_file", "run_command"];

pub const CONTEXT_REBUILT_STEP: &str = "agent_context_rebuilt";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerationToolApprovalOutcome {
    Allowed,
    Denied,
    Cancelled,
    Detached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerationApprovalScope {
    Once,
    Chat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationApprovalPrompt {
    pub stream_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub summary: String,
    pub scopes: Option<Vec<GenerationApprovalScope>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProducedFileRecord {
    pub relative_path: String,
    pub operation: String,
    pub bytes: usize,
}

impl ProducedFileRecord {
    /// First-party tool name matching this file mutation (`write_file` or `edit_file`).
    pub fn tool_name(&self) -> &'static str {
        if self.operation == "written" { "write_file" } else { "edit_file" }
    }

    /// Serializes this record to the JSON object carried under `producedFile`.
    pub fn to_produced_file_value(&self) -> Value {
        json!({
            "relativePath": self.relative_path,
            "operation": self.operation,
            "bytes": self.bytes,
        })
    }

    /// Wraps this record in the tool-result details object `{ "producedFile": ... }`.
    pub fn to_details_value(&self) -> Value {
        json!({ "producedFile": self.to_produced_file_value() })
    }

    /// Workspace-relative `design/**/*.html` path when this write targets a live design page.
    pub fn written_page_path(&self) -> Option<String> {
        written_page_path(self.tool_name(), Some(&self.to_details_value()))
    }

    /// Routes this write into the design-canvas written-page/route/component sinks.
    pub fn route_written_file(&self, sinks: RouteWrittenFileSinks<'_>) {
        route_written_file(self.tool_name(), Some(&self.to_details_value()), sinks);
    }
}

pub trait GenerationTimelinePort: Send + Sync {
    fn tool_started(&self, tool_call_id: &str, tool_name: &str, args: &Map);
    fn tool_running(&self, tool_call_id: &str);
    fn tool_awaiting_approval(&self, tool_call_id: &str);
    fn tool_finished(
        &self,
        tool_call_id: &str,
        status: AcpActivityTerminalStatus,
        result_details: Option<&Value>,
        stopped_by_user: bool,
    );
    fn public_tool_call_id(&self, tool_call_id: &str) -> Option<String>;
}

impl GenerationTimelinePort for Mutex<GenerationTimelineProjector> {
    fn tool_started(&self, tool_call_id: &str, tool_name: &str, args: &Map) {
        let val = Value::Object(args.clone());
        self.lock().unwrap_or_else(|e| e.into_inner()).tool_started(tool_call_id, tool_name, Some(&val));
    }

    fn tool_running(&self, tool_call_id: &str) {
        self.lock().unwrap_or_else(|e| e.into_inner()).tool_running(tool_call_id);
    }

    fn tool_awaiting_approval(&self, tool_call_id: &str) {
        self.lock().unwrap_or_else(|e| e.into_inner()).tool_awaiting_approval(tool_call_id);
    }

    fn tool_finished(
        &self,
        tool_call_id: &str,
        status: AcpActivityTerminalStatus,
        result_details: Option<&Value>,
        stopped_by_user: bool,
    ) {
        let status_str = match status {
            AcpActivityTerminalStatus::Completed => "completed",
            AcpActivityTerminalStatus::Failed => "failed",
            AcpActivityTerminalStatus::Blocked => "blocked",
            AcpActivityTerminalStatus::Cancelled => "cancelled",
        };
        self.lock().unwrap_or_else(|e| e.into_inner()).tool_finished(
            tool_call_id,
            status_str,
            result_details,
            stopped_by_user,
        );
    }

    fn public_tool_call_id(&self, tool_call_id: &str) -> Option<String> {
        self.lock().unwrap_or_else(|e| e.into_inner()).public_tool_call_id(tool_call_id)
    }
}

#[async_trait]
pub trait GenerationApprovalPort: Send + Sync {
    async fn request_approval(
        &self,
        prompt: GenerationApprovalPrompt,
        cancel: CancellationToken,
    ) -> GenerationToolApprovalOutcome;
    fn take_approval_scope(&self, stream_id: &str, public_tool_call_id: &str) -> Option<GenerationApprovalScope>;
    /// The agent went away from its call of an Aiden tool: an approval that waits for it ends.
    fn tool_call_dropped(&self, _tool_call_id: &str) {}
}

#[async_trait]
pub trait GenerationQuestionPort: Send + Sync {
    async fn request_question(
        &self,
        tool_call_id: &str,
        questions: Vec<AskUserQuestion>,
        cancel: CancellationToken,
    ) -> AskUserQuestionResponse;
}

pub fn approval_card_tool(kind: AcpApprovalKind, file_change: Option<AcpFileChangeKind>) -> &'static str {
    if kind == AcpApprovalKind::FileChange
        && let Some(fc) = file_change
    {
        return match fc {
            AcpFileChangeKind::Delete => "delete_file",
            AcpFileChangeKind::Move => "move_file",
        };
    }
    match kind {
        AcpApprovalKind::Command => "run_command",
        AcpApprovalKind::FileChange => "edit_file",
        AcpApprovalKind::FileRead => "read_file",
        AcpApprovalKind::Fetch => "web_fetch",
        AcpApprovalKind::Other => "agent_tool",
    }
}

pub fn approval_summary(label: &str, request: &AcpApprovalRequest) -> String {
    let verb = if request.kind == AcpApprovalKind::FileChange
        && let Some(fc) = request.file_change
    {
        match fc {
            AcpFileChangeKind::Delete => "delete files",
            AcpFileChangeKind::Move => "move files",
        }
    } else {
        match request.kind {
            AcpApprovalKind::Command => "run a command",
            AcpApprovalKind::FileChange => "change files",
            AcpApprovalKind::FileRead => "read files",
            AcpApprovalKind::Fetch => "fetch from the web",
            AcpApprovalKind::Other => "use a tool",
        }
    };
    let mut lines = vec![format!("{label} wants to {verb}: {}", request.title)];
    if !request.paths.is_empty() {
        lines.push(format!("Files: {}", request.paths.join(", ")));
    }
    if let Some(warning) = &request.warning {
        lines.push(format!("Warning from {label}: {warning}"));
    }
    lines.join("\n")
}

const MAX_LABEL: usize = 60;

fn is_reserved_label(label: &str) -> bool {
    matches!(label, "Other" | "Type something." | "Next")
}

fn prompt_label(label: &str, index: usize, used: &mut HashSet<String>) -> String {
    let collapsed = label.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut candidate: String = collapsed.chars().take(MAX_LABEL).collect::<String>().trim().to_owned();
    if candidate.is_empty() || is_reserved_label(&candidate) || used.contains(&candidate) {
        let suffix = format!(" ({})", index + 1);
        let base = if candidate.is_empty() { "Option" } else { candidate.as_str() };
        let keep = MAX_LABEL.saturating_sub(suffix.chars().count());
        let trimmed: String = base.chars().take(keep).collect();
        candidate = format!("{trimmed}{suffix}");
    }
    used.insert(candidate.clone());
    candidate
}

#[derive(Debug, Clone)]
pub struct MappedQuestion {
    pub question: AskUserQuestion,
    pub labels: HashMap<String, String>,
}

/// `questionFor`.
pub fn question_for(question: &AcpQuestion) -> Option<MappedQuestion> {
    let options: Vec<_> = question.options.iter().take(4).collect();
    if options.len() < 2 {
        return None;
    }
    let mut used = HashSet::new();
    let mut labels = HashMap::new();
    let mut mapped = Vec::with_capacity(options.len());
    for (idx, opt) in options.into_iter().enumerate() {
        let label = prompt_label(&opt.label, idx, &mut used);
        labels.insert(label.clone(), opt.id.clone());
        let desc = opt.label.trim();
        mapped.push(AskUserQuestionOption {
            label: label.clone(),
            description: if desc.is_empty() { label } else { desc.to_owned() },
        });
    }
    let title: String = question.title.trim().chars().take(1_000).collect();
    Some(MappedQuestion {
        question: AskUserQuestion {
            question: if title.is_empty() { "Choose an option.".to_owned() } else { title },
            header: "Question".to_owned(),
            multi_select: false,
            options: mapped,
        },
        labels,
    })
}

pub struct AcpGenerationHostOptions {
    pub chat_id: String,
    pub stream_id: String,
    pub label: String,
    pub folder_path: Option<String>,
    pub folder_identity: Option<AcpRootIdentity>,
    pub scratch_dir: String,
    pub permission: Arc<dyn Fn() -> AcpHostPermission + Send + Sync>,
    pub timeline: Arc<dyn GenerationTimelinePort>,
    pub stopped_by_user: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub approvals: Arc<dyn GenerationApprovalPort>,
    pub questions: Option<Arc<dyn GenerationQuestionPort>>,
    pub on_file_write: Option<Arc<dyn Fn(ProducedFileRecord) + Send + Sync>>,
    pub clock: Option<Arc<dyn Clock>>,
}

pub struct AcpGenerationHost {
    options: AcpGenerationHostOptions,
    notices: AtomicU64,
    clock: Arc<dyn Clock>,
}

impl AcpGenerationHost {
    pub fn new(options: AcpGenerationHostOptions) -> Self {
        let clock = options.clock.clone().unwrap_or_else(|| Arc::new(SystemClock::new()));
        Self { options, notices: AtomicU64::new(0), clock }
    }

    fn current_roots(&self) -> Vec<AcpRoot> {
        if let Some(id) = &self.options.folder_identity
            && (self.options.permission)() != AcpHostPermission::None
        {
            vec![AcpRoot::Identity(id.clone())]
        } else {
            Vec::new()
        }
    }
}

#[async_trait]
impl AcpTurnHost for AcpGenerationHost {
    fn chat_id(&self) -> &str {
        &self.options.chat_id
    }

    fn cwd(&self) -> &str {
        if let Some(id) = &self.options.folder_identity {
            return &id.path;
        }
        if let Some(p) = &self.options.folder_path {
            return p;
        }
        &self.options.scratch_dir
    }

    fn roots(&self) -> Vec<AcpRoot> {
        self.current_roots()
    }

    fn permission(&self) -> AcpHostPermission {
        (self.options.permission)()
    }

    async fn request_approval(
        &self,
        request: AcpApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<AcpApprovalOutcome, AcpHarnessError> {
        let id = request.activity_id.as_deref().unwrap_or(&request.tool_call_id);
        self.options.timeline.tool_awaiting_approval(id);
        let public_id = self.options.timeline.public_tool_call_id(id).unwrap_or_else(|| id.to_owned());
        let prompt = GenerationApprovalPrompt {
            stream_id: self.options.stream_id.clone(),
            tool_call_id: public_id.clone(),
            tool_name: approval_card_tool(request.kind, request.file_change).to_owned(),
            summary: approval_summary(&self.options.label, &request),
            scopes: request.offers_always.then(|| vec![GenerationApprovalScope::Once, GenerationApprovalScope::Chat]),
        };
        let outcome = self.options.approvals.request_approval(prompt, cancel).await;
        match outcome {
            GenerationToolApprovalOutcome::Allowed => {
                self.options.timeline.tool_running(id);
                if self.options.approvals.take_approval_scope(&self.options.stream_id, &public_id)
                    == Some(GenerationApprovalScope::Chat)
                {
                    Ok(AcpApprovalOutcome::AllowAlways)
                } else {
                    Ok(AcpApprovalOutcome::AllowOnce)
                }
            }
            GenerationToolApprovalOutcome::Denied => Ok(AcpApprovalOutcome::Reject),
            GenerationToolApprovalOutcome::Cancelled | GenerationToolApprovalOutcome::Detached => {
                Ok(AcpApprovalOutcome::Cancelled)
            }
        }
    }

    fn supports_questions(&self) -> bool {
        self.options.questions.is_some()
    }

    async fn ask_question(&self, question: AcpQuestion, cancel: CancellationToken) -> Option<String> {
        let port = self.options.questions.as_ref()?;
        let mapped = question_for(&question)?;
        let tool_call_id = format!("acp-question-{}", self.clock.now_ms());
        let response = port.request_question(&tool_call_id, vec![mapped.question], cancel).await;
        if response.cancelled {
            return None;
        }
        match response.answers.first()? {
            AskUserQuestionAnswer::Option { answer, .. } => mapped.labels.get(answer).cloned(),
            _ => None,
        }
    }

    fn activity_started(&self, id: &str, tool_name: &str, args: Map) {
        self.options.timeline.tool_started(id, tool_name, &args);
    }

    fn activity_running(&self, id: &str) {
        self.options.timeline.tool_running(id);
    }

    fn activity_finished(&self, id: &str, status: AcpActivityTerminalStatus, details: Option<Value>) {
        let stopped_by_user = status == AcpActivityTerminalStatus::Cancelled
            && self.options.stopped_by_user.as_ref().is_some_and(|f| f());
        self.options.timeline.tool_finished(id, status, details.as_ref(), stopped_by_user);
    }

    fn bridgeable_tools(&self, tools: &[Tool]) -> Vec<Tool> {
        tools.iter().filter(|t| !AGENT_DUPLICATED_TOOL_NAMES.contains(&t.name.as_str())).cloned().collect()
    }

    fn bridged_call_dropped(&self, tool_call_id: &str) {
        self.options.approvals.tool_call_dropped(tool_call_id);
    }

    fn notice(&self, _text: &str) {
        let n = self.notices.fetch_add(1, Ordering::SeqCst) + 1;
        let id = format!("acp-notice-{n}");
        self.options.timeline.tool_started(&id, CONTEXT_REBUILT_STEP, &Map::new());
        self.options.timeline.tool_finished(&id, AcpActivityTerminalStatus::Completed, None, false);
    }

    fn on_file_write(&self, absolute_path: &str, before: Option<&str>, after: &str) {
        let Some(cb) = &self.options.on_file_write else {
            return;
        };
        let roots = self.current_roots();
        let Some(relative_path) = relative_display_path(absolute_path, &roots) else {
            return;
        };
        cb(ProducedFileRecord {
            relative_path,
            operation: if before.is_none() { "written" } else { "edited" }.to_owned(),
            bytes: after.len(),
        });
    }
}

pub fn create_acp_generation_host(options: AcpGenerationHostOptions) -> Arc<AcpGenerationHost> {
    Arc::new(AcpGenerationHost::new(options))
}

#[derive(Debug, Clone, Default)]
pub struct CanHostAcpHarnessInput<'a> {
    pub renderer_owner: bool,
    pub remote_owner: bool,
    pub bot: bool,
    pub assistant: bool,
    pub usage_source: Option<&'a str>,
    pub interaction_surface: Option<&'a str>,
}

/// `canHostAcpHarness`.
pub fn can_host_acp_harness(input: &CanHostAcpHarnessInput<'_>) -> bool {
    input.renderer_owner
        && !input.remote_owner
        && !input.bot
        && !input.assistant
        && matches!(input.usage_source, None | Some("chat"))
        && matches!(input.interaction_surface, None | Some("desktop"))
}
