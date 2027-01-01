//! Chat fork, Edit in fork, and Duplicate chat (`main/services/chat-fork-service.ts`).

use aiden_chats::fork::{ChatForkError, ChatForkErrorCode, WorkspaceAssignment, WorkspaceHold};
use aiden_json::Value;
use aiden_transcript_core::effects::ForkPosition;

use crate::app::App;

/// Forks or duplicates `source_chat_id`.
///
/// - `fork_at == None`: Duplicate chat (all visible messages, no `forkedFrom`).
/// - `fork_at == Some((message_id, ForkPosition::At))`: Fork after a settled reply (`position: "after"`).
/// - `fork_at == Some((message_id, ForkPosition::Before))`: Edit in fork (`position: "before"`).
///   If `message_id` is the very first message (no prior messages), opens a prefilled draft and
///   persists nothing until sent.
pub fn fork_or_duplicate(
    app: &mut App,
    source_chat_id: &str,
    fork_at: Option<(&str, ForkPosition)>,
) -> Result<Option<String>, String> {
    fork_chat(app, source_chat_id, fork_at, None, None)
}

/// "Fork with summary…" (`ForkPosition::At`, after a settled reply) or "Edit in fork with
/// summary…" (`ForkPosition::Before`, before a later prompt, which is pre-filled for editing):
/// the fork starts with a pending summary of what the source did after the fork point
/// (`forkSummary: { instructions? }`), holding its sends until the summary is ready, retried, or
/// skipped. The first prompt has nothing before it, so it can't fork with a summary
/// (`chat-pane.tsx` `forkFromMessage`).
pub fn fork_with_summary(
    app: &mut App,
    source_chat_id: &str,
    message_id: &str,
    position: ForkPosition,
    instructions: Option<&str>,
) -> Result<Option<String>, String> {
    let instructions = instructions.map(str::trim).filter(|text| !text.is_empty());
    fork_chat(app, source_chat_id, Some((message_id, position)), Some(instructions), None)
}

/// "Continue in a new chat" (`chats:continueInNewChat`): the conversation up to its last reply goes on in
/// `workspace_id`, because this chat's folder is gone.
pub fn continue_in_new_chat(app: &mut App, source_chat_id: &str, workspace_id: &str) -> Result<(), String> {
    fork_chat(app, source_chat_id, None, None, Some(workspace_id)).map(drop)
}

fn fork_chat(
    app: &mut App,
    source_chat_id: &str,
    fork_at: Option<(&str, ForkPosition)>,
    summary: Option<Option<&str>>,
    continue_in: Option<&str>,
) -> Result<Option<String>, String> {
    if crate::turns::recovery::is_append_reconciliation_required(app, source_chat_id) {
        return Err(crate::turns::recovery::APPEND_RECONCILIATION_COPY.to_owned());
    }
    // The copy opens in place of this chat.
    if let Some(reason) = app.held_reason() {
        return Err(reason);
    }
    let route_at_start = app.route().clone();
    crate::turns::recovery::guard_image_recovery_copy(app, source_chat_id)?;
    if app.turns.live.contains_key(source_chat_id) {
        return Err("Finish the current response or approval before copying this chat.".to_owned());
    }
    let chats = &app.services.chats;
    // Edit in fork gives the prompt's own files back.
    let edits = matches!(fork_at, Some((_, ForkPosition::Before)));
    let source = if edits { chats.get_with_all_files(source_chat_id) } else { chats.get(source_chat_id) }
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "The chat is no longer available.".to_owned())?;
    let source_workspace_id = source
        .get("workspaceId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(crate::workspaces::DEFAULT_WORKSPACE_ID)
        .to_owned();

    // Edit in fork on the first prompt: prefill a fresh draft without persisting a new chat.
    let mut prefill_prompt: Option<String> = None;
    let mut prefill_attachments = Vec::new();
    let mut prefill_grabbed = Vec::new();
    if let Some((message_id, ForkPosition::Before)) = fork_at {
        let messages = source.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        let pos = messages
            .iter()
            .position(|m| m.get("id").and_then(Value::as_str) == Some(message_id))
            .ok_or_else(|| "The fork point is no longer available.".to_owned())?;
        if messages[pos].get("role").and_then(Value::as_str) != Some("user") {
            return Err("That message is no longer in this chat.".to_owned());
        }
        let prompt_text = messages[pos].get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
        // `prefill = { text, attachments: attachmentsWithBytes(...), grabbedElements }`.
        (prefill_attachments, prefill_grabbed) = fork_prefill(source_chat_id, &messages[pos]);
        let earlier_prompt = messages[..pos].iter().any(|m| m.get("role").and_then(Value::as_str) == Some("user"));
        if !earlier_prompt && summary.is_some() {
            return Err("The first prompt has nothing before it to fork with a summary.".to_owned());
        }
        if !earlier_prompt {
            let draft_ws = crate::workspaces::sidebar_group_id(app, &source_workspace_id);
            app.new_chat(Some(&draft_ws));
            prefill_prompt_text(app, &prompt_text);
            // `seedComposerAttachments` / `seedComposerGrabbedElements`.
            app.composer.attachments = prefill_attachments;
            app.composer.grabbed_elements = prefill_grabbed;
            app.sync();
            return Ok(None);
        }
        prefill_prompt = Some(prompt_text);
    }

    let deps = DesktopForkDeps {
        app,
        journal: app.services.sessions.pi_store().map(aiden_chat_orchestration::fork_journal::StoreForkJournal::new),
    };
    let caller = DesktopForkCaller;
    let service = aiden_chats::fork::ChatForkService::new(&deps);
    let store_fork_at = fork_at.map(|(msg_id, pos)| {
        let label = match pos {
            ForkPosition::At => "after",
            ForkPosition::Before => "before",
        };
        (msg_id, label)
    });
    let request = aiden_chats::fork::ChatForkRequest {
        chat_id: source_chat_id,
        fork_at: store_fork_at,
        summary: summary.map(|instructions| aiden_chats::fork::ForkSummaryRequest { instructions }),
        continue_in,
    };
    let copied = service.fork(&request, &caller).map_err(|error| error.to_string())?;
    // A No workspace copy landed in a fresh hidden home.
    app.reload_workspaces();
    let new_id = copied
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "The copied chat has no id.".to_owned())?;

    let copy = crate::turns::recovery::PendingCopy {
        source_chat_id: source_chat_id.to_owned(),
        new_chat_id: new_id.clone(),
        prefill_prompt,
        prefill_attachments,
        prefill_grabbed,
        route_at_start,
    };
    if app.turns.test_seams.hold_copy_visible_history {
        app.turns.test_seams.hold_copy_visible_history = false;
        app.turns.test_seams.pending_copies.push(copy);
        return Ok(Some(new_id));
    }
    finish_copy(app, copy);
    Ok(Some(new_id))
}

/// `chat-fork-service-main.ts` dependencies for this window.
struct DesktopForkDeps<'a> {
    app: &'a App,
    /// `piCompactionSessionStore`: the fork keeps the source's model context and frozen head.
    journal: Option<aiden_chat_orchestration::fork_journal::StoreForkJournal>,
}

impl aiden_chats::fork::ChatForkDeps for DesktopForkDeps<'_> {
    fn store(&self) -> &aiden_chats::store::ChatStore {
        &self.app.services.chats
    }

    /// `llmClient.beginChatCopy`: a chat with a live reply, or one being deleted, is not copied.
    fn begin_chat_copy(&self, chat_id: &str) -> Option<Box<dyn Fn() + '_>> {
        if self.app.turns.live.contains_key(chat_id) || self.app.services.deleting_chats.is_deleting(chat_id) {
            return None;
        }
        Some(Box::new(|| {}))
    }

    fn workspace_exists(&self, workspace_id: &str) -> Result<bool, ChatForkError> {
        if workspace_id == crate::workspaces::DEFAULT_WORKSPACE_ID {
            return Ok(true);
        }
        self.app
            .services
            .stores
            .get_workspace(workspace_id)
            .map(|workspace| workspace.is_some())
            .map_err(|error| ChatForkError::new(ChatForkErrorCode::Unavailable, error.to_string()))
    }

    /// `reserveNoWorkspaceChat`: a private No workspace chat's copy gets its own fresh hidden
    /// folder with the default `"ask"` permission; named workspaces keep their id.
    fn prepare_workspace(&self, source_workspace_id: &str) -> Result<Option<WorkspaceAssignment>, ChatForkError> {
        let is_no_workspace = self
            .app
            .services
            .stores
            .get_workspace(source_workspace_id)
            .ok()
            .flatten()
            .is_some_and(|w| w.get("noWorkspace").and_then(Value::as_bool) == Some(true));
        if !is_no_workspace {
            return Ok(None);
        }
        let unavailable = |message: String| ChatForkError::new(ChatForkErrorCode::Unavailable, message);
        let created = crate::workspaces::create_no_workspace(self.app).map_err(unavailable)?;
        let workspace_id = created
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| unavailable("The workspace has no id.".to_owned()))?;
        Ok(Some(WorkspaceAssignment { workspace_id, release: None }))
    }

    /// `releaseNoWorkspaceAfterChat`: drop a fresh hidden home whose copy never landed.
    fn release_unused_workspace(&self, workspace_id: &str) -> Result<(), ChatForkError> {
        crate::workspaces::release_no_workspace_by_id(self.app, workspace_id);
        Ok(())
    }

    /// `unresolvedGuiArtifactMessage`: an unrecovered image blocks the copy.
    fn blocked_reason(&self, chat_id: &str) -> Result<Option<String>, ChatForkError> {
        Ok(crate::turns::recovery::guard_image_recovery_copy(self.app, chat_id).err())
    }

    fn supports_continue(&self) -> bool {
        true
    }

    fn workspace_folder_missing(&self, workspace_id: &str) -> Option<bool> {
        let workspace = self.app.services.stores.get_workspace(workspace_id).ok()??;
        Some(crate::workspace_folder::workspace_folder_missing(&workspace))
    }

    fn supports_summaries(&self) -> bool {
        self.app.services.fork_summaries.get().is_some()
    }

    /// `forkSummaryService.run(chatId)`: summarize in the background; each state change
    /// refreshes the window.
    fn start_summary(&self, chat_id: &str) {
        if let Some(summaries) = self.app.services.fork_summaries.get() {
            drop(summaries.run(chat_id));
        }
    }

    fn new_chat_id(&self) -> Option<String> {
        Some(aiden_subagents::new_ids::new_safe_uuid(self.app.env.ids.as_ref()))
    }

    /// `journal: piCompactionSessionStore` (`chat-fork-service-main.ts`): the fork carries the
    /// source's journal through the cut, so its first turn reuses the frozen chat head and the
    /// prompt cache. A source with no provable boundary (or an in-memory host) degrades to a
    /// visible-history rebuild.
    fn journal(&self) -> Option<&dyn aiden_chats::fork::ChatForkJournal> {
        self.journal.as_ref().map(|journal| journal as &dyn aiden_chats::fork::ChatForkJournal)
    }
}

/// The window as a fork caller. The desktop has no workspace mutation gate, so its hold never
/// aborts.
struct DesktopForkCaller;

struct NoHold;

impl WorkspaceHold for NoHold {
    fn is_aborted(&self) -> bool {
        false
    }

    fn release(&self) {}
}

impl aiden_chats::fork::ChatForkCaller for DesktopForkCaller {
    fn admit_workspace(&self, _workspace_id: &str) -> Result<Box<dyn WorkspaceHold + '_>, ChatForkError> {
        Ok(Box::new(NoHold))
    }
}

/// Puts the prompt of Edit in fork in the message box. It may be an app's or a visual's, and the chat
/// does not say, so it comes back as words, with the quotes and review comments it was sent with.
fn prefill_prompt_text(app: &mut App, prompt: &str) {
    let (chips, words) = aiden_composer_core::draft_store::split_sent(prompt);
    app.composer.put_back(&aiden_slash::core::quote_submitted_command(words), false);
    app.composer.chips = chips;
}

/// Settles a finished `copyVisibleHistory`: the copy is listed, and it opens only while the person
/// is still where they started it (`if (!mountedRef.current || chatIdRef.current !== sourceChatId)
/// return;` in `chat-pane.tsx` `copyChat`), so a late copy never overrides newer navigation.
pub(crate) fn finish_copy(app: &mut App, copy: crate::turns::recovery::PendingCopy) {
    app.reload_chats();
    if *app.route() != copy.route_at_start || app.is_chat_deleted(&copy.new_chat_id) {
        app.sync();
        return;
    }
    app.navigate(aiden_shell_core::route::Route::Chat { chat_id: copy.new_chat_id });
    if let Some(prompt) = copy.prefill_prompt {
        prefill_prompt_text(app, &prompt);
        app.composer.attachments = copy.prefill_attachments;
        app.composer.grabbed_elements = copy.prefill_grabbed;
    }
    app.sync();
}

/// NOTE O-browser5a: Edit in fork's prompt attachments with their bytes (`attachmentsWithBytes`;
/// the source chat was read with its files, so an image or a PDF without its bytes is left out) and its
/// grabbed browser elements (`structuredClone(message.grabbedElements)`).
fn fork_prefill(
    chat_id: &str,
    message: &Value,
) -> (Vec<aiden_protocol::Attachment>, Vec<aiden_shared::browser_element_grab::GrabbedElementContextV1>) {
    let attachments: Vec<aiden_protocol::Attachment> = message
        .get("attachments")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(|a| aiden_json::from_value_ref(a).ok()).collect())
        .unwrap_or_default();
    let attachments =
        aiden_transcript_core::stored_attachments::attachments_with_bytes(chat_id, &attachments, |_, _| {
            Err::<String, ()>(())
        });
    let grabbed = aiden_shared::browser_element_grab::parse_grabbed_elements(
        message.get("grabbedElements"),
        aiden_shared::browser_element_grab::GrabbedElementsParseMode::Stored,
    )
    .ok()
    .flatten()
    .unwrap_or_default();
    (attachments, grabbed)
}
