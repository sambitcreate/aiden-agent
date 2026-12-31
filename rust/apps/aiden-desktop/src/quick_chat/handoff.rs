//! "Expand to Aiden": what Quick Chat hands over, and what the main window makes of it
//! (`handleExpand` in `floating-chat-app.tsx`, the hand-offs of `root-view.tsx` and `chat-pane.tsx`).

use aiden_composer_core::queue::QueuedChatMessage;
use aiden_json::{Value, json};
use aiden_protocol::Attachment;
use aiden_shell_core::drafts::CreateDraftOptions;
use aiden_shell_core::quick_chat::{HandoffQueuedMessage, QuickChatExpandRequest};
use aiden_shell_core::route::Route;

use super::state::{QuickChatAttachment, QuickChatHost, QuickChatTargetMode};
use crate::app::App;
use crate::turns::queue;
use crate::workspaces::DEFAULT_WORKSPACE_ID;

/// The workspace a draft goes to, and whether it stays Temporary. Without a project that is the
/// hidden No workspace home, which is made when there is none.
fn draft_target<H: QuickChatHost>(host: &mut H) -> Result<(String, bool), String> {
    let temporary = match host.qc_state().target_mode.clone() {
        QuickChatTargetMode::Workspace { workspace_id } => return Ok((workspace_id, false)),
        QuickChatTargetMode::Ephemeral => true,
        QuickChatTargetMode::NoWorkspace => false,
    };
    let mut hidden: Vec<String> = host.qc_workspaces().into_iter().filter(|w| w.no_workspace).map(|w| w.id).collect();
    hidden.sort_by_key(|id| id != DEFAULT_WORKSPACE_ID);
    match hidden.into_iter().next() {
        Some(home) => Ok((home, temporary)),
        None => Ok((host.qc_create_no_workspace()?.id, temporary)),
    }
}

/// Handle Expand button in State 1 (draft) or State 2 (chat).
pub fn handle_expand<H: QuickChatHost>(host: &mut H) {
    if host.qc_state().expanding || host.qc_state().sending {
        return;
    }
    host.qc_state_mut().expanding = true;
    let request = match host.qc_state().chat.clone() {
        Some(chat) => {
            let draft_text = {
                let t = host.qc_state().input.text.clone();
                if t.is_empty() { None } else { Some(t) }
            };
            let draft_attachments = {
                let atts: Vec<Value> = host.qc_state().attachments.iter().map(QuickChatAttachment::to_value).collect();
                if atts.is_empty() { None } else { Some(atts) }
            };
            let queued_messages = {
                let q: Vec<HandoffQueuedMessage> = host
                    .qc_state()
                    .queued_messages
                    .iter()
                    .map(|m| HandoffQueuedMessage {
                        content: m.content.clone(),
                        attachments: m.attachments.iter().map(QuickChatAttachment::to_value).collect(),
                    })
                    .collect();
                if q.is_empty() { None } else { Some(q) }
            };
            QuickChatExpandRequest::Chat { chat_id: chat.id, draft_text, draft_attachments, queued_messages }
        }
        None => {
            let (workspace_id, ephemeral) = match draft_target(host) {
                Ok(target) => target,
                Err(reason) => {
                    host.qc_state_mut().expanding = false;
                    host.qc_toast_error(if reason.trim().is_empty() {
                        "Could not expand into Aiden."
                    } else {
                        &reason
                    });
                    return;
                }
            };
            let sel = host.qc_state().selected_model.clone();
            QuickChatExpandRequest::Draft {
                workspace_id,
                text: host.qc_state().input.text.clone(),
                attachments: host.qc_state().attachments.iter().map(QuickChatAttachment::to_value).collect(),
                provider_id: (!sel.provider_id.is_empty()).then_some(sel.provider_id),
                model: (!sel.model.is_empty()).then_some(sel.model),
                ephemeral,
            }
        }
    };
    let result = host.qc_expand_to_main(request);
    if !result.ok {
        host.qc_state_mut().expanding = false;
    }
}

/// Helper to build a JSON representation of `QuickChatExpandRequest` for handler core / logging.
#[must_use]
pub fn expand_request_to_json(req: &QuickChatExpandRequest) -> Value {
    match req {
        QuickChatExpandRequest::Draft { workspace_id, text, attachments, provider_id, model, ephemeral } => {
            let mut obj = aiden_json::Object::new();
            obj.insert("kind", "draft".into());
            obj.insert("workspaceId", workspace_id.clone().into());
            obj.insert("text", text.clone().into());
            obj.insert("attachments", Value::Array(attachments.clone()));
            if let Some(p) = provider_id {
                obj.insert("providerId", p.clone().into());
            }
            if let Some(m) = model {
                obj.insert("model", m.clone().into());
            }
            if *ephemeral {
                obj.insert("ephemeral", true.into());
            }
            Value::Object(obj)
        }
        QuickChatExpandRequest::Chat { chat_id, draft_text, draft_attachments, queued_messages } => {
            let mut obj = aiden_json::Object::new();
            obj.insert("kind", "chat".into());
            obj.insert("chatId", chat_id.clone().into());
            if let Some(t) = draft_text {
                obj.insert("draftText", t.clone().into());
            }
            if let Some(a) = draft_attachments {
                obj.insert("draftAttachments", Value::Array(a.clone()));
            }
            if let Some(q) = queued_messages {
                let arr: Vec<Value> = q
                    .iter()
                    .map(|item| {
                        json!({
                            "content": item.content,
                            "attachments": item.attachments,
                        })
                    })
                    .collect();
                obj.insert("queuedMessages", Value::Array(arr));
            }
            Value::Object(obj)
        }
    }
}

fn attachments(handed_over: Vec<Value>) -> Vec<Attachment> {
    handed_over.into_iter().filter_map(|attachment| aiden_json::from_value(attachment).ok()).collect()
}

/// The main window takes over what Quick Chat had: an open chat with its unsent words, files and
/// queued messages, or a draft, which becomes a new chat. `thinking_level` is the effort picked
/// with the draft's model.
pub(super) fn take_over(s: &mut App, request: QuickChatExpandRequest, thinking_level: Option<String>) {
    match request {
        QuickChatExpandRequest::Draft { workspace_id, text, attachments: files, provider_id, model, ephemeral } => {
            if let (Some(provider_id), Some(model)) = (provider_id, model) {
                let picked = aiden_feature_models::ModelSelection { provider_id, model, thinking_level };
                if s.providers.selection != picked {
                    s.providers.selection = picked;
                    s.save_selection();
                }
            }
            open_draft(s, &workspace_id, &text, attachments(files), ephemeral);
        }
        QuickChatExpandRequest::Chat { chat_id, draft_text, draft_attachments, queued_messages } => {
            s.restore_unsent(
                &chat_id,
                &draft_text.unwrap_or_default(),
                attachments(draft_attachments.unwrap_or_default()),
            );
            queue_messages(s, &chat_id, queued_messages.unwrap_or_default());
            s.navigate(Route::Chat { chat_id });
        }
    }
    s.sync();
}

/// `openNewChatIn(workspaceId, text, { attachments, ephemeral })`: always a draft of its own, so
/// what stands in the new chat that is open now stays there.
fn open_draft(s: &mut App, workspace_id: &str, text: &str, files: Vec<Attachment>, ephemeral: bool) {
    s.keep_draft();
    let id = aiden_subagents::new_ids::new_safe_uuid(s.env.ids.as_ref());
    let options = CreateDraftOptions { id: Some(id.clone()), ephemeral, ..CreateDraftOptions::default() };
    if let Err(error) = s.shell_cores.drafts.create(workspace_id, options) {
        // An id nobody has used is never refused.
        eprintln!("aiden: could not open a chat for Quick Chat's draft: {error}");
    }
    s.shell_cores.drafts.set_has_content(&id, !text.trim().is_empty() || !files.is_empty());
    s.draft_workspaces.insert(id.clone(), workspace_id.to_owned());
    s.restore_unsent(&id, text, files);
    if s.turns.append_reconciliation_required {
        // The words wait in the sidebar.
        s.toast_error_now("Reload Aiden before creating another chat.", None);
        return;
    }
    s.open_draft(&id);
    s.focus_composer_soon();
}

/// The messages that waited behind the reply. When it has ended meanwhile they wait for the person,
/// so nothing is sent blindly into a chat that failed or finished.
fn queue_messages(s: &mut App, chat_id: &str, messages: Vec<HandoffQueuedMessage>) {
    if !messages.is_empty() && !s.turns.live.contains_key(chat_id) {
        queue::pause(s, chat_id);
    }
    for message in messages {
        let row = QueuedChatMessage {
            attachments: attachments(message.attachments),
            ..QueuedChatMessage::text(s.env.ids.uuid(), message.content)
        };
        // Main drops what its queue has no room for; it goes to the message box instead.
        if queue::queue_row(s, chat_id, row.clone()).is_err() {
            s.restore_unsent(chat_id, &row.text, row.attachments);
        }
    }
}
