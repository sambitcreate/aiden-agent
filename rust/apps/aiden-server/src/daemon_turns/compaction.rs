//! `packages/cli/src/daemon-compaction-memory.ts`: how `aiden serve` compacts a chat, after a
//! reply or between two steps of one turn. No memory fact reaches a stored summary, and a kept
//! tail that would fill the window is moved into the summary too.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use aiden_agent_core::{AgentMessage, convert_to_llm};
use aiden_agent_runtime::journal::JournalSession;
use aiden_agent_runtime::session::{CompactionAppend, SessionEntry, SessionPort};
use aiden_compaction::engine::{
    CompactionSettings, DEFAULT_COMPACTION_SETTINGS, Preparation, compute_file_lists, estimate_tokens,
    prepare_compaction, summary_prompt,
};
use aiden_compaction::facts::{memory_fact_lines_in_branch, without_memory_facts, without_stated_memory_facts};
use aiden_compaction::{bound_preparation_retained_tail, compact_messages_for_llm_summary, feasible_settings};
use aiden_generation_core::prompt_cache::with_prompt_cache_breakpoints_payload;
use aiden_json::{Value, json};
use aiden_pi_ai::AbortHandle;
use aiden_pi_ai::transport::PayloadFn;
use aiden_pi_ai::types::{
    CacheRetention, Context, Message, MessageContent, Model, SimpleStreamOptions, StopReason, SystemMessage, Tool,
    UserMessage,
};
use aiden_shared::provider_failure::provider_error_log_label;

use super::{
    CanonicalDirectoryIdentity, CliAuthorityCheck, CliModelRuntime, CliWorkspace, DaemonChats, DaemonGenerationRun,
    OneShotTurn, TurnEvent, WorkspaceAccess, access_for, access_for_workspace, assert_canonical_directory_identity,
    assistant_text, lock,
};

/// Cached session prefix stored after a completed turn for cached-prefix compaction.
#[derive(Debug, Clone)]
pub struct CachedSessionPrefix {
    /// Model id + api used on the turn.
    pub provider: String,
    /// Model id.
    pub model_id: String,
    /// System prompt sent on the turn.
    pub system_prompt: String,
    /// Tools sent on the turn.
    pub tools: Vec<Tool>,
    /// Transcript messages up to and including the turn's reply.
    pub messages: Vec<Message>,
    /// Stable head if present.
    pub stable_head: Option<String>,
}

/// Inputs for [`compact_without_memory_facts`].
pub struct CompactionInput<'a> {
    /// Model runtime used to dispatch the summarization request.
    pub runtime: &'a CliModelRuntime,
    /// Model used for summarization.
    pub model: &'a Model,
    /// Optional explicit API key override (`None` resolves via `runtime`'s `ProviderAuthPort`).
    pub api_key: Option<&'a str>,
    /// Conversation messages to summarize.
    pub messages_to_summarize: &'a [Message],
    /// Memory facts previously injected into this chat's prompt.
    pub told_facts: &'a HashSet<String>,
    /// Currently approved memory facts for the workspace.
    pub approved_facts: &'a [String],
    /// Optional cached session prefix from the just-completed turn for cached-prefix continuation.
    pub cached_prefix: Option<&'a CachedSessionPrefix>,
    /// The kept tail was cut down, so the summary must cover the latest messages too.
    pub tail_shortened: bool,
    /// The checkpoint this summary replaces.
    pub previous_summary: Option<&'a str>,
    /// Tokens reserved for the reply; the summary may use most of them.
    pub reserve_tokens: f64,
    /// Current session branch entries (used to detect memory facts recorded in the branch).
    pub branch_entries: &'a [aiden_agent_runtime::SessionEntry],
    /// Optional authority revalidation hook checked before/during compaction dispatch.
    pub assert_authority: Option<&'a CliAuthorityCheck>,
    /// Abort handle tied to turn cancellation/shutdown.
    pub abort: AbortHandle,
}

/// Runs compaction for a daemon chat, stripping memory facts from the summarizer input and
/// discarding any summary that restates a told or removed fact (`compactWithoutMemoryFacts`).
pub fn compact_without_memory_facts(input: CompactionInput<'_>) -> Result<Option<String>, String> {
    let CompactionInput {
        runtime,
        model,
        api_key,
        messages_to_summarize,
        told_facts,
        approved_facts,
        cached_prefix,
        tail_shortened,
        previous_summary,
        reserve_tokens,
        branch_entries,
        assert_authority,
        abort,
    } = input;
    if let Some(check) = assert_authority {
        check()?;
    }
    let mut facts = memory_fact_lines_in_branch(branch_entries);
    for f in told_facts {
        facts.push(f.clone());
    }
    for f in approved_facts {
        facts.push(f.clone());
    }
    let agent_msgs: Vec<AgentMessage> = messages_to_summarize.iter().map(message_to_agent).collect();
    let summarized = compact_messages_for_llm_summary(&without_memory_facts(&agent_msgs));

    if let Some(check) = assert_authority {
        check()?;
    }

    let summary_text = if facts.is_empty()
        && let Some(prefix) = cached_prefix
        && prefix.provider == model.provider
        && prefix.model_id == model.id
    {
        // Cached-prefix continuation: identical system, tools, and messages + summary instruction,
        // at default cache lifetime (`CacheRetention::Short`, never `1h`).
        let mut msgs = vec![Message::System(SystemMessage {
            content: MessageContent::Text(prefix.system_prompt.clone()),
            sections: None,
            tools_added: if prefix.tools.is_empty() { None } else { Some(prefix.tools.clone()) },
            tools_removed: None,
            timestamp: 0.0,
        })];
        msgs.extend(prefix.messages.clone());
        msgs.push(Message::User(UserMessage {
            content: MessageContent::Text(aiden_compaction::cached_prefix::cached_prefix_summary_instruction(
                None,
                tail_shortened,
            )),
            timestamp: 0.0,
        }));
        let context = Context { system_prompt: None, messages: msgs, tools: None };
        let opts = SimpleStreamOptions {
            api_key: api_key.map(str::to_owned),
            cache_retention: Some(CacheRetention::Short),
            ..SimpleStreamOptions::default()
        };
        let resolved = runtime.resolve_runtime_from_context(&model.provider, &model.id)?;
        let stable_head = prefix.stable_head.clone();
        let on_payload: Option<Box<PayloadFn>> = stable_head.map(|head| {
            Box::new(move |payload: &Value, payload_model: &Model| {
                with_prompt_cache_breakpoints_payload(
                    payload,
                    &payload_model.api,
                    Some(head.as_str()),
                    aiden_generation_core::prompt_cache::CacheModel {
                        id: Some(&payload_model.id),
                        name: Some(&payload_model.name),
                    },
                )
            }) as Box<PayloadFn>
        });
        let resp = resolved.stream_simple(&context, &opts, abort, None, on_payload.as_deref())?;
        if resp.stop_reason == StopReason::Aborted {
            return Ok(None);
        }
        if resp.stop_reason == StopReason::Error {
            return Err(resp.error_message.unwrap_or_else(|| "Compaction failed.".to_owned()));
        }
        assistant_text(&resp)
    } else {
        if let Some(check) = assert_authority {
            check()?;
        }
        // Isolated request: Pi's summary prompt over the filtered history, with its tool calls and
        // results, and the checkpoint it replaces.
        let prompt = summary_prompt(&summarized, model, reserve_tokens, None, previous_summary);
        let msgs = vec![
            Message::System(SystemMessage {
                content: MessageContent::Text(prompt.system_prompt.to_owned()),
                sections: None,
                tools_added: None,
                tools_removed: None,
                timestamp: 0.0,
            }),
            Message::User(UserMessage { content: MessageContent::Text(prompt.text), timestamp: 0.0 }),
        ];
        let context = Context { system_prompt: None, messages: msgs, tools: None };
        let opts = SimpleStreamOptions {
            api_key: api_key.map(str::to_owned),
            max_tokens: Some(prompt.max_tokens),
            cache_retention: Some(CacheRetention::Short),
            ..SimpleStreamOptions::default()
        };
        let resolved = runtime.resolve_runtime_from_context(&model.provider, &model.id)?;
        let resp = resolved.stream_simple(&context, &opts, abort, None, None)?;
        if resp.stop_reason == StopReason::Aborted {
            return Ok(None);
        }
        if resp.stop_reason == StopReason::Error {
            return Err(resp.error_message.unwrap_or_else(|| "Compaction failed.".to_owned()));
        }
        assistant_text(&resp)
    };

    let kept = without_stated_memory_facts(&summary_text, &facts);
    if kept.restated {
        return Ok(None);
    }
    Ok(Some(kept.text))
}

fn message_to_agent(msg: &Message) -> AgentMessage {
    match msg {
        Message::System(s) => AgentMessage::System(s.clone()),
        Message::User(u) => AgentMessage::User(u.clone()),
        Message::Assistant(a) => AgentMessage::Assistant(a.clone()),
        Message::ToolResult(t) => AgentMessage::ToolResult(t.clone().into()),
    }
}

/// The trigger of a model that reports no context window.
const UNKNOWN_WINDOW_TRIGGER_TOKENS: f64 = 16_000.0;

/// What one turn's compactions need, whichever step they follow.
pub(super) struct TurnCompaction<'a, F> {
    pub(super) stream_id: &'a str,
    pub(super) chat_id: &'a str,
    pub(super) run: &'a Arc<DaemonGenerationRun>,
    pub(super) session: &'a JournalSession,
    pub(super) keep_recent_tokens: u64,
    pub(super) runtime: &'a CliModelRuntime,
    pub(super) model: &'a Model,
    pub(super) api_key: Option<&'a str>,
    pub(super) workspace: &'a CliWorkspace,
    pub(super) workspace_root: Option<&'a Path>,
    pub(super) pinned_workspace: Option<&'a CanonicalDirectoryIdentity>,
    pub(super) has_workspace_access: bool,
    pub(super) one_shot: Option<&'a OneShotTurn>,
    pub(super) send: &'a F,
}

/// Pi's budgets, bound to a small window, and the context size that triggers a compaction.
fn budgets(model: &Model, keep_recent_tokens: u64) -> Option<(CompactionSettings, f64)> {
    let settings = CompactionSettings { keep_recent_tokens: keep_recent_tokens as f64, ..DEFAULT_COMPACTION_SETTINGS };
    if model.context_window <= 0.0 {
        return Some((settings, UNKNOWN_WINDOW_TRIGGER_TOKENS));
    }
    let settings = feasible_settings(settings, model.context_window).ok()?;
    Some((settings, model.context_window - settings.reserve_tokens))
}

/// The messages a compaction summarizes and keeps, and whether it cut the kept tail short.
/// `None` when nothing would be summarized.
fn plan(branch: &[SessionEntry], settings: CompactionSettings, model: &Model) -> Option<(Preparation, bool)> {
    let raw = prepare_compaction(branch, settings)?;
    let bounded = (model.context_window > 0.0).then(|| bound_preparation_retained_tail(&raw, model)).flatten();
    let shortened = bounded.is_some();
    let preparation = bounded.unwrap_or(raw);
    let empty = preparation.messages_to_summarize.is_empty() && preparation.turn_prefix_messages.is_empty();
    (!empty).then_some((preparation, shortened))
}

impl DaemonChats {
    /// Compacts the chat when its context reached the trigger and holds more than the kept tail.
    /// Returns whether a checkpoint was written, so a running turn continues from the journal.
    pub(super) async fn compact_turn<F: Fn(&str, Value)>(
        &self,
        turn: &TurnCompaction<'_, F>,
        messages: &[Message],
        prompt_tokens: u64,
    ) -> Result<bool, String> {
        let TurnCompaction { stream_id, chat_id, run, session, model, .. } = *turn;
        let Some((settings, trigger)) = budgets(model, turn.keep_recent_tokens) else { return Ok(false) };
        let estimate =
            |messages: &[Message]| messages.iter().map(|m| estimate_tokens(&message_to_agent(m))).sum::<f64>();
        // Tool results that arrived after the reply are not in its usage.
        let unread = messages.iter().rposition(|m| matches!(m, Message::Assistant(_))).map_or(0, |last| last + 1);
        let context_tokens = match prompt_tokens {
            0 => estimate(messages),
            reported => reported as f64 + estimate(&messages[unread..]),
        };
        if context_tokens < trigger {
            return Ok(false);
        }
        let branch = session.branch().await.map_err(|e| e.0)?;
        let Some((preparation, tail_shortened)) = plan(&branch, settings, model) else { return Ok(false) };
        let told = lock(&self.memory_facts_told).get(chat_id).cloned().unwrap_or_default();
        let approved = self.approved_memory_facts(turn.workspace_root);
        // The recorded request ends at the turn's last answer; a step still in progress is past it.
        let cached = if unread == messages.len() { lock(&self.session_prefixes).get(chat_id).cloned() } else { None };
        let check = self.compaction_authority(turn);
        let runtime = turn.runtime.clone();
        runtime.bind_authority(Arc::clone(&check));
        let summarized: Vec<AgentMessage> =
            preparation.messages_to_summarize.iter().chain(&preparation.turn_prefix_messages).cloned().collect();
        let summarized = convert_to_llm(&summarized);
        let (model, api_key) = (model.clone(), turn.api_key.map(str::to_owned));
        let previous_summary = preparation.previous_summary.clone();
        let report = |event: TurnEvent| {
            if let Some(one_shot) = turn.one_shot {
                (one_shot.on_event)(&event);
            }
        };
        let ended = |summary: Option<String>, aborted: bool, error: Option<String>| TurnEvent::CompactionEnd {
            summary,
            tokens_before: context_tokens,
            aborted,
            error,
        };
        report(TurnEvent::CompactionStart);
        // Tied to the run, so a stop or shutdown aborts the summary at once.
        let abort = AbortHandle::new();
        run.set_abort_handle(Some(abort.clone()));
        let outcome = tokio::task::spawn_blocking(move || {
            compact_without_memory_facts(CompactionInput {
                runtime: &runtime,
                model: &model,
                api_key: api_key.as_deref(),
                messages_to_summarize: &summarized,
                told_facts: &told,
                approved_facts: &approved,
                cached_prefix: cached.as_ref(),
                tail_shortened,
                previous_summary: previous_summary.as_deref(),
                reserve_tokens: settings.reserve_tokens,
                branch_entries: &branch,
                assert_authority: Some(&check),
                abort,
            })
        })
        .await;
        run.set_abort_handle(None);
        if run.stop_requested() {
            report(ended(None, true, None));
            return Err("Generation cancelled.".to_owned());
        }
        let failure = match outcome {
            Ok(Ok(Some(summary))) => {
                let (read_files, modified_files) = compute_file_lists(&preparation.file_ops);
                let details = (!read_files.is_empty() || !modified_files.is_empty())
                    .then(|| json!({ "readFiles": read_files, "modifiedFiles": modified_files }));
                session
                    .append_compaction(CompactionAppend {
                        id: format!("compact_{}", uuid::Uuid::new_v4().simple()),
                        summary: summary.clone(),
                        retained_tail: preparation.retained_tail,
                        tokens_before: context_tokens,
                        details,
                        usage: None,
                    })
                    .await
                    .map_err(|e| e.0)?;
                lock(&self.session_prefixes).remove(chat_id);
                report(ended(Some(summary), false, None));
                return Ok(true);
            }
            // The summary restated a removed or told memory fact, so policy discarded it.
            Ok(Ok(None)) => {
                report(ended(None, false, None));
                return Ok(false);
            }
            Ok(Err(error)) => error,
            Err(error) => format!("Compaction task failed: {error}"),
        };
        // The provider's own words can repeat the key it refused, and this line goes to `serve.log`.
        let label = provider_error_log_label(&failure);
        self.log_diagnostic(&format!("auto-compaction failed for {chat_id}: {label}"));
        let failure = format!("The conversation could not be compacted ({label}).");
        report(ended(None, false, Some(failure.clone())));
        (turn.send)("chat:status", json!({ "streamId": stream_id, "phase": "compaction_failed", "message": failure }));
        Ok(false)
    }

    /// Whether the turn may still act for its workspace, checked before each summary request.
    fn compaction_authority<F>(&self, turn: &TurnCompaction<'_, F>) -> CliAuthorityCheck {
        let run = Arc::clone(turn.run);
        let pinned = turn.pinned_workspace.cloned();
        let (workspace_id, folder) = (turn.workspace.id.clone(), turn.workspace.folder_path.clone());
        let state_dir = self.state_dir.clone();
        let has_workspace_access = turn.has_workspace_access;
        Arc::new(move || {
            if run.stop_requested() {
                return Err("Compaction cancelled.".to_owned());
            }
            if let Some(pinned) = &pinned {
                assert_canonical_directory_identity(pinned)?;
            }
            if has_workspace_access
                && (access_for_workspace(&state_dir, &workspace_id) == WorkspaceAccess::None
                    || access_for(&state_dir, Path::new(&folder)) == WorkspaceAccess::None)
            {
                return Err("Workspace instruction access changed.".to_owned());
            }
            Ok(())
        })
    }
}
