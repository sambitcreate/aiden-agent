//! 1:1 Rust port of `renderer/lib/hosts/remote-stream-translator.ts`.

use aiden_composer_core::ask_user_question::{AskUserQuestionPrompt, parse_ask_user_questions};
use aiden_generation_core::recaps::InstalledRecaps;
use aiden_generation_core::timeline::parse_generation_timeline;
use aiden_json::{Object as AidenObject, Value as AidenValue};
use aiden_protocol::{AgentStep, AgentStepStatus, ChatMessage, ChatRole, GenerationTimeline, GenerationTimelineStatus};
use aiden_shared::tool_approval_scope::{ToolApprovalScope, parse_tool_approval_scope};
use aiden_transcript_core::activity::{
    ActivityMark, AgentActivity, AgentActivityInput, AgentActivityPhase, ToolActivity, ToolActivityState,
    resolve_agent_activity,
};

use crate::hosts::remote_chat_mapper::without_host_local_recaps;
use crate::types::{PeerRunEvent, PeerRunStreamState, PeerRunSubscription};

/// `RemoteRunStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteRunStatus {
    Idle,
    Running,
    Done,
    Error,
    Cancelled,
}

impl RemoteRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Done => "done",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Error | Self::Cancelled)
    }
}

/// `RemoteToolActivity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteToolActivity {
    pub tool_id: String,
    pub state: ToolActivityState,
    pub label: String,
    pub tool_name: String,
}

impl RemoteToolActivity {
    pub fn as_tool_activity(&self) -> ToolActivity {
        ToolActivity { state: self.state, label: self.label.clone(), tool_name: self.tool_name.clone() }
    }
}

/// Renderer approval prompt produced from a remote run stream or remote approval refresh.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteRunApprovalPrompt {
    pub approval_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub summary: String,
    pub details: Option<AidenValue>,
    pub reading: Option<aiden_shared::command_reading::CommandReading>,
    pub can_allow: bool,
    pub scopes: Option<Vec<ToolApprovalScope>>,
    pub source: Option<String>,
}

/// `RemoteRunView`.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteRunView {
    pub run_id: Option<String>,
    pub chat_id: Option<String>,
    pub origin: Option<String>,
    pub cursor: u64,
    pub status: RemoteRunStatus,
    pub ended: bool,
    pub text: String,
    pub reasoning: String,
    pub text_streaming: bool,
    pub timeline: Option<GenerationTimeline>,
    pub tool: Option<RemoteToolActivity>,
    pub approvals: Vec<RemoteRunApprovalPrompt>,
    pub questions: Vec<AskUserQuestionPrompt>,
    pub error_message: Option<String>,
    pub done_message_id: Option<String>,
    pub handed_off: bool,
    pub incomplete: bool,
    pub reasoning_incomplete: bool,
    pub replayed_text_length: usize,
}

/// `RemoteRunStep`.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteRunStep {
    pub view: RemoteRunView,
    pub refetch: bool,
}

/// `initialRemoteRunView`.
pub fn initial_remote_run_view(run_id: Option<String>, chat_id: Option<String>) -> RemoteRunView {
    RemoteRunView {
        run_id,
        chat_id,
        origin: None,
        cursor: 0,
        status: RemoteRunStatus::Idle,
        ended: false,
        text: String::new(),
        reasoning: String::new(),
        text_streaming: false,
        timeline: None,
        tool: None,
        approvals: Vec::new(),
        questions: Vec::new(),
        error_message: None,
        done_message_id: None,
        handed_off: false,
        incomplete: false,
        reasoning_incomplete: false,
        replayed_text_length: 0,
    }
}

fn non_empty_str(value: Option<&AidenValue>) -> Option<String> {
    value.and_then(AidenValue::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn status_from_host_state(state: Option<&str>, fallback: RemoteRunStatus) -> RemoteRunStatus {
    match state {
        Some("working" | "needs_approval" | "needs_input") => RemoteRunStatus::Running,
        Some("done") => RemoteRunStatus::Done,
        Some("failed") => RemoteRunStatus::Error,
        Some("cancelled") => RemoteRunStatus::Cancelled,
        _ => fallback,
    }
}

fn approval_prompt_from_obj(payload: &AidenObject) -> Option<RemoteRunApprovalPrompt> {
    let approval_id = non_empty_str(payload.get("approvalId"))?;
    let details = payload.get("details").filter(|v| v.as_object().is_some()).cloned();
    let scopes: Vec<ToolApprovalScope> = payload
        .get("scopes")
        .and_then(AidenValue::as_array)
        .map(|arr| arr.iter().filter_map(parse_tool_approval_scope).collect())
        .unwrap_or_default();
    Some(RemoteRunApprovalPrompt {
        approval_id,
        tool_call_id: payload.get("toolCallId").and_then(AidenValue::as_str).unwrap_or("").to_owned(),
        tool_name: non_empty_str(payload.get("toolName")).unwrap_or_else(|| "Tool".to_owned()),
        summary: non_empty_str(payload.get("summary")).unwrap_or_else(|| "Aiden needs approval.".to_owned()),
        details,
        reading: None,
        can_allow: payload.get("detailsOmitted").and_then(AidenValue::as_bool) != Some(true)
            && payload.get("canAllow").and_then(AidenValue::as_bool) != Some(false),
        scopes: (!scopes.is_empty()).then_some(scopes),
        source: Some("remote".to_owned()),
    })
}

fn approval_prompt(value: &AidenValue) -> Option<RemoteRunApprovalPrompt> {
    approval_prompt_from_obj(value.as_object()?)
}

fn question_prompt_from_obj(payload: &AidenObject, run_id: &str) -> Option<AskUserQuestionPrompt> {
    let prompt_id = non_empty_str(payload.get("promptId"))?;
    let tool_call_id = non_empty_str(payload.get("toolCallId"))?;
    let questions = parse_ask_user_questions(payload.get("questions")?)?;
    let expires_at = payload
        .get("expiresAt")
        .and_then(AidenValue::as_str)
        .filter(|s| time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).is_ok())
        .map(str::to_owned);
    Some(AskUserQuestionPrompt { prompt_id, stream_id: run_id.to_owned(), tool_call_id, questions, expires_at })
}

fn question_prompt(value: &AidenValue, run_id: &str) -> Option<AskUserQuestionPrompt> {
    question_prompt_from_obj(value.as_object()?, run_id)
}

fn push_unique_approval(list: &mut Vec<RemoteRunApprovalPrompt>, prompt: Option<RemoteRunApprovalPrompt>) {
    if let Some(p) = prompt
        && !list.iter().any(|e| e.approval_id == p.approval_id)
    {
        list.push(p);
    }
}

fn push_unique_question(list: &mut Vec<AskUserQuestionPrompt>, prompt: Option<AskUserQuestionPrompt>) {
    if let Some(p) = prompt
        && !list.iter().any(|e| e.prompt_id == p.prompt_id)
    {
        list.push(p);
    }
}

fn settled_prompts(mut view: RemoteRunView) -> RemoteRunView {
    view.tool = None;
    view.approvals.clear();
    view.questions.clear();
    view.text_streaming = false;
    view
}

fn parse_timeline_field(value: Option<&AidenValue>) -> Option<GenerationTimeline> {
    parse_generation_timeline(value?, None, None, &InstalledRecaps).map(without_host_local_recaps)
}

/// `applyRemoteRunEvent`.
pub fn apply_remote_run_event(current: &RemoteRunView, event: &PeerRunEvent) -> RemoteRunStep {
    let mut view = if current.run_id.as_deref() != Some(event.stream_id.as_str()) {
        initial_remote_run_view(Some(event.stream_id.clone()), current.chat_id.clone())
    } else {
        current.clone()
    };

    if event.event_type == "run.ended" {
        if view.ended || event.sequence < view.cursor {
            return RemoteRunStep { view: current.clone(), refetch: false };
        }
    } else if event.event_type == "snapshot" {
        if event.sequence < view.cursor {
            return RemoteRunStep { view: current.clone(), refetch: false };
        }
    } else if event.sequence <= view.cursor {
        return RemoteRunStep { view: current.clone(), refetch: false };
    }

    if view.status.is_terminal() && event.event_type != "run.ended" && event.event_type != "snapshot" {
        return RemoteRunStep { view: current.clone(), refetch: false };
    }

    view.cursor = view.cursor.max(event.sequence);
    let payload = &event.payload;
    if let Some(chat_id) = non_empty_str(payload.get("chatId")) {
        view.chat_id = Some(chat_id);
    }

    match event.event_type.as_str() {
        "run.started" => {
            view.status = RemoteRunStatus::Running;
            view.origin = non_empty_str(payload.get("origin"));
            RemoteRunStep { view, refetch: true }
        }
        "status" => {
            view.status = RemoteRunStatus::Running;
            RemoteRunStep { view, refetch: false }
        }
        "text_delta" => {
            let chunk = payload.get("text").and_then(AidenValue::as_str).unwrap_or("");
            view.status = RemoteRunStatus::Running;
            view.text.push_str(chunk);
            view.text_streaming = !chunk.is_empty();
            RemoteRunStep { view, refetch: false }
        }
        "reasoning_delta" => {
            let chunk = payload.get("text").and_then(AidenValue::as_str).unwrap_or("");
            view.status = RemoteRunStatus::Running;
            view.reasoning.push_str(chunk);
            view.text_streaming = false;
            RemoteRunStep { view, refetch: false }
        }
        "tool_started" => {
            let name = non_empty_str(payload.get("name")).unwrap_or_else(|| "Tool".to_owned());
            let tool_id = non_empty_str(payload.get("toolId")).unwrap_or_default();
            view.status = RemoteRunStatus::Running;
            view.text_streaming = false;
            view.tool = Some(RemoteToolActivity {
                tool_id,
                state: ToolActivityState::Running,
                label: name.clone(),
                tool_name: name,
            });
            RemoteRunStep { view, refetch: false }
        }
        "tool_finished" => {
            let tool_id = payload.get("toolId").and_then(AidenValue::as_str);
            if let Some(tool) = &mut view.tool
                && Some(tool.tool_id.as_str()) == tool_id
            {
                tool.state = if payload.get("status").and_then(AidenValue::as_str) == Some("failed") {
                    ToolActivityState::Failed
                } else {
                    ToolActivityState::Finished
                };
            }
            RemoteRunStep { view, refetch: false }
        }
        "timeline" => {
            if let Some(tl) = parse_timeline_field(payload.get("timeline")) {
                view.timeline = Some(tl);
            }
            RemoteRunStep { view, refetch: false }
        }
        "approval_required" => {
            push_unique_approval(&mut view.approvals, approval_prompt_from_obj(payload));
            RemoteRunStep { view, refetch: false }
        }
        "approval_resolved" => {
            let id = payload.get("approvalId").and_then(AidenValue::as_str);
            view.approvals.retain(|e| Some(e.approval_id.as_str()) != id);
            RemoteRunStep { view, refetch: false }
        }
        "question_required" => {
            let run_id = view.run_id.clone().unwrap_or_default();
            push_unique_question(&mut view.questions, question_prompt_from_obj(payload, &run_id));
            RemoteRunStep { view, refetch: false }
        }
        "question_resolved" => {
            let id = payload.get("promptId").and_then(AidenValue::as_str);
            view.questions.retain(|e| Some(e.prompt_id.as_str()) != id);
            RemoteRunStep { view, refetch: false }
        }
        "snapshot" => {
            if payload.get("reason").and_then(AidenValue::as_str) == Some("gap") {
                let run_id = view.run_id.clone().unwrap_or_default();
                let mut approvals = Vec::new();
                if let Some(arr) = payload.get("approvals").and_then(AidenValue::as_array) {
                    for entry in arr {
                        push_unique_approval(&mut approvals, approval_prompt(entry));
                    }
                }
                let mut questions = Vec::new();
                if let Some(arr) = payload.get("questions").and_then(AidenValue::as_array) {
                    for entry in arr {
                        push_unique_question(&mut questions, question_prompt(entry, &run_id));
                    }
                }
                let timeline = parse_timeline_field(payload.get("timeline"));
                let fallback =
                    if view.status == RemoteRunStatus::Idle { RemoteRunStatus::Running } else { view.status };
                let status = status_from_host_state(payload.get("state").and_then(AidenValue::as_str), fallback);
                let reply_text = payload.get("replyText").and_then(AidenValue::as_str);
                let reply_reasoning = payload.get("replyReasoning").and_then(AidenValue::as_str);
                view.status = status;
                view.text = reply_text.unwrap_or("").to_owned();
                view.reasoning = reply_reasoning.unwrap_or("").to_owned();
                view.replayed_text_length = reply_text.map(|s| s.encode_utf16().count()).unwrap_or(0);
                view.timeline = timeline;
                view.text_streaming = false;
                view.tool = None;
                view.approvals = if status.is_terminal() { Vec::new() } else { approvals };
                view.questions = if status.is_terminal() { Vec::new() } else { questions };
                view.incomplete = !status.is_terminal() && reply_text.is_none();
                view.reasoning_incomplete = !status.is_terminal() && reply_reasoning.is_none();
                RemoteRunStep { view, refetch: true }
            } else {
                // `reset`: the provider restarted this reply; the text starts over.
                view.text.clear();
                view.reasoning.clear();
                view.text_streaming = false;
                view.incomplete = false;
                view.reasoning_incomplete = false;
                view.replayed_text_length = 0;
                view.timeline = None;
                view.tool = None;
                RemoteRunStep { view, refetch: false }
            }
        }
        "done" => {
            view = settled_prompts(view);
            view.status = RemoteRunStatus::Done;
            view.done_message_id = non_empty_str(payload.get("messageId"));
            RemoteRunStep { view, refetch: true }
        }
        "error" => {
            view = settled_prompts(view);
            view.status = RemoteRunStatus::Error;
            view.error_message = Some(
                non_empty_str(payload.get("message")).unwrap_or_else(|| "The run on that computer failed.".to_owned()),
            );
            RemoteRunStep { view, refetch: true }
        }
        "cancelled" => {
            view = settled_prompts(view);
            view.status = RemoteRunStatus::Cancelled;
            RemoteRunStep { view, refetch: true }
        }
        "run.ended" => {
            let was_terminal = view.status.is_terminal();
            let status = if was_terminal {
                view.status
            } else {
                status_from_host_state(payload.get("state").and_then(AidenValue::as_str), RemoteRunStatus::Done)
            };
            view = settled_prompts(view);
            view.status = status;
            view.ended = true;
            RemoteRunStep { view, refetch: !was_terminal }
        }
        _ => RemoteRunStep { view, refetch: false },
    }
}

/// `applyRemoteRunEvents`.
pub fn apply_remote_run_events(current: &RemoteRunView, events: &[PeerRunEvent]) -> RemoteRunStep {
    let mut view = current.clone();
    let mut refetch = false;
    for event in events {
        let step = apply_remote_run_event(&view, event);
        view = step.view;
        refetch |= step.refetch;
    }
    RemoteRunStep { view, refetch }
}

/// `applyRemoteRunStreamState`.
pub fn apply_remote_run_stream_state(current: &RemoteRunView, state: PeerRunStreamState) -> RemoteRunStep {
    if matches!(state, PeerRunStreamState::Ended | PeerRunStreamState::Gone | PeerRunStreamState::Idle)
        && current.run_id.is_some()
        && !current.ended
    {
        let was_terminal = current.status.is_terminal();
        let next_status = if was_terminal {
            current.status
        } else if current.status == RemoteRunStatus::Idle {
            RemoteRunStatus::Idle
        } else {
            RemoteRunStatus::Done
        };
        let mut view = settled_prompts(current.clone());
        view.status = next_status;
        view.ended = true;
        return RemoteRunStep { view, refetch: !was_terminal };
    }
    RemoteRunStep { view: current.clone(), refetch: false }
}

/// `applyRemoteRunSubscription`.
pub fn apply_remote_run_subscription(current: &RemoteRunView, subscription: &PeerRunSubscription) -> RemoteRunStep {
    let mut view = current.clone();
    if let Some(chat_id) = &subscription.chat_id {
        view.chat_id = Some(chat_id.clone());
    }
    let Some(sub_run_id) = &subscription.run_id else {
        return RemoteRunStep { view, refetch: false };
    };
    let mut refetch = false;
    if view.run_id.as_deref() != Some(sub_run_id.as_str()) {
        view = initial_remote_run_view(Some(sub_run_id.clone()), view.chat_id.clone());
    }
    let first = subscription.events.first();
    if subscription.truncated && first.is_none_or(|e| view.cursor < e.sequence) {
        view.text.clear();
        view.reasoning.clear();
        view.text_streaming = false;
        view.incomplete = true;
        view.reasoning_incomplete = true;
        view.replayed_text_length = 0;
        view.timeline = None;
        view.tool = None;
        refetch = true;
    }
    let folded = apply_remote_run_events(&view, &subscription.events);
    view = folded.view;
    view.replayed_text_length = if view.incomplete { 0 } else { view.text.encode_utf16().count() };
    refetch |= folded.refetch;
    let state_step = apply_remote_run_stream_state(&view, subscription.state);
    RemoteRunStep { view: state_step.view, refetch: refetch || state_step.refetch }
}

/// `handOffRemoteRun`.
pub fn hand_off_remote_run(mut view: RemoteRunView) -> RemoteRunView {
    if view.status.is_terminal() && !view.handed_off {
        view.handed_off = true;
    }
    view
}

fn failure_is_persisted(messages: &[ChatMessage]) -> bool {
    let Some(last) = messages.last() else { return false };
    last.role == ChatRole::Assistant
        && (last.provider_failure.is_some()
            || last.timeline.as_ref().is_some_and(|t| t.status == GenerationTimelineStatus::Failed))
}

fn latest_active_tool_step(timeline: Option<&GenerationTimeline>) -> Option<(String, String)> {
    let tl = timeline?;
    tl.steps.iter().rev().find_map(|step| match step {
        AgentStep::Tool(t) if t.status == AgentStepStatus::Running => Some((t.label.to_string(), t.tool_name.clone())),
        _ => None,
    })
}

/// `RemoteRunTranscript`.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteRunTranscript {
    pub streaming_text: Option<String>,
    pub streaming_reasoning: Option<String>,
    pub timeline: Option<GenerationTimeline>,
    pub agent_activity: Option<AgentActivity>,
    pub error: Option<String>,
    pub stream_complete: bool,
    pub persisted_handoff_message_id: Option<String>,
}

/// `remoteRunTranscript`.
pub fn remote_run_transcript(view: &RemoteRunView, messages: &[ChatMessage]) -> RemoteRunTranscript {
    let active = view.status == RemoteRunStatus::Running && !view.ended;
    let persisted = view.handed_off
        || view.done_message_id.as_deref().is_some_and(|done_id| messages.iter().any(|m| m.id == done_id));
    let has_content = (!view.incomplete && !view.text.is_empty())
        || (!view.reasoning_incomplete && !view.reasoning.is_empty())
        || view.timeline.is_some();
    let handoff = view.status == RemoteRunStatus::Done && !persisted && has_content;
    let show_row = active || handoff;
    let streaming_text =
        if show_row { Some(if view.incomplete { String::new() } else { view.text.clone() }) } else { None };
    let pending_question = !view.questions.is_empty() && view.approvals.is_empty();
    let tool_activity = if let Some((label, tool_name)) = latest_active_tool_step(view.timeline.as_ref()) {
        Some(ToolActivity { state: ToolActivityState::Running, label, tool_name })
    } else if let Some(tool) = &view.tool
        && tool.state == ToolActivityState::Running
    {
        Some(tool.as_tool_activity())
    } else {
        None
    };

    let agent_activity = if active && pending_question {
        Some(AgentActivity {
            phase: AgentActivityPhase::Waiting,
            label: "Waiting for an answer".to_owned(),
            mark: ActivityMark::Glance,
            can_retry_now: None,
        })
    } else if active {
        resolve_agent_activity(&AgentActivityInput {
            is_starting: view.text.is_empty()
                && view.reasoning.is_empty()
                && tool_activity.is_none()
                && !view.incomplete,
            is_stopping: false,
            is_model_loading: false,
            streaming_text: streaming_text.clone(),
            text_streaming: view.text_streaming,
            pending_approval: !view.approvals.is_empty(),
            tool_activity,
            usage_limit_wait: None,
            model_call_retry: None,
            now: 0.0,
        })
    } else {
        None
    };

    RemoteRunTranscript {
        streaming_text,
        streaming_reasoning: (show_row && !view.reasoning_incomplete && !view.reasoning.is_empty())
            .then(|| view.reasoning.clone()),
        timeline: if show_row { view.timeline.clone() } else { None },
        agent_activity,
        error: if view.status == RemoteRunStatus::Error && !failure_is_persisted(messages) {
            view.error_message.clone()
        } else {
            None
        },
        stream_complete: handoff,
        persisted_handoff_message_id: None,
    }
}
