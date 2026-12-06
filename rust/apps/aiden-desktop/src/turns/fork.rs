//! Chat fork, Edit in fork, and Duplicate chat (`main/services/chat-fork-service.ts`).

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
    if crate::turns::recovery::is_append_reconciliation_required(app, source_chat_id) {
        return Err(crate::turns::recovery::APPEND_RECONCILIATION_COPY.to_owned());
    }
    let route_at_start = app.route().clone();
    crate::turns::recovery::guard_image_recovery_copy(app, source_chat_id)?;
    if app.turns.live.contains_key(source_chat_id) {
        return Err("Finish the current response or approval before copying this chat.".to_owned());
    }
    let source = app
        .services
        .chats
        .get(source_chat_id)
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
    if let Some((message_id, ForkPosition::Before)) = fork_at {
        let messages = source.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        let pos = messages
            .iter()
            .position(|m| m.get("id").and_then(Value::as_str) == Some(message_id))
            .ok_or_else(|| "The fork point is no longer available.".to_owned())?;
        let prompt_text = messages[pos].get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
        if pos == 0 {
            let draft_ws = crate::workspaces::sidebar_group_id(app, &source_workspace_id);
            app.new_chat(Some(&draft_ws));
            app.composer.edit = rune::TextEdit::new(prompt_text);
            app.sync();
            return Ok(None);
        }
        prefill_prompt = Some(prompt_text);
    }

    // Private noWorkspace chats always get a fresh isolated folder with default `"ask"` permission.
    let is_no_workspace = app
        .services
        .stores
        .get_workspace(&source_workspace_id)
        .ok()
        .flatten()
        .is_some_and(|w| w.get("noWorkspace").and_then(Value::as_bool) == Some(true));
    let target_workspace_id = if is_no_workspace {
        let created = crate::workspaces::create_no_workspace(app)?;
        let id = created
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "The workspace has no id.".to_owned())?;
        app.reload_workspaces();
        id
    } else {
        source_workspace_id
    };

    let store_fork_at = fork_at.map(|(msg_id, pos)| {
        let label = match pos {
            ForkPosition::At => "after",
            ForkPosition::Before => "before",
        };
        (msg_id, label)
    });
    let copied = app
        .services
        .chats
        .copy_visible_history(source_chat_id, &target_workspace_id, store_fork_at)
        .map_err(|e| e.to_string())?;
    let new_id = copied
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "The copied chat has no id.".to_owned())?;

    let copy = crate::turns::recovery::PendingCopy {
        source_chat_id: source_chat_id.to_owned(),
        new_chat_id: new_id.clone(),
        prefill_prompt,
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

/// Settles a finished `copyVisibleHistory`: the copy is listed, and it opens only while the person
/// is still where they started it (`if (!mountedRef.current || chatIdRef.current !== sourceChatId)
/// return;` in `chat-pane.tsx` `copyChat`), so a late copy never overrides newer navigation.
pub(crate) fn finish_copy(app: &mut App, copy: crate::turns::recovery::PendingCopy) {
    app.reload_chats();
    if *app.route() != copy.route_at_start {
        app.sync();
        return;
    }
    app.navigate(aiden_shell_core::route::Route::Chat { chat_id: copy.new_chat_id });
    if let Some(prompt) = copy.prefill_prompt {
        app.composer.edit = rune::TextEdit::new(prompt);
    }
    app.sync();
}
