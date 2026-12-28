//! Whether a chat's Computer Use call may run, and under which approval mode.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_approvals::approval_mode::{ApprovalMode, effective_approval_mode, parse_approval_mode};
use aiden_chat_orchestration::{ApprovalAsk, ApprovalNeed};
use aiden_chats::ChatStore;
use aiden_config::PortableConfigStores;
use aiden_json::Value;

use super::find_workspace_record;

/// The run's approval mode for Computer Use (`runApproval?.mode`): the chat's workspace mode, a
/// Full workspace being Never ask, else the global mode.
pub fn computer_use_run_mode(
    stores: &PortableConfigStores,
    workspaces: &Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    chat_id: &str,
) -> ApprovalMode {
    let settings_doc = stores.settings.load().ok();
    let settings_obj = settings_doc.as_ref().and_then(|d| d.get("settings"));
    let local_doc = stores.local.load().ok();
    let workspace_id = workspaces.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).map(|(id, _)| id.clone());
    let workspace_record = workspace_id.as_deref().and_then(|id| find_workspace_record(local_doc.as_ref(), id));
    let global_mode = effective_approval_mode(settings_obj, true);
    workspace_record.as_ref().and_then(|w| parse_approval_mode(w.get("approvalMode"))).unwrap_or_else(|| {
        if workspace_record.as_ref().and_then(|w| w.get("permission")).and_then(Value::as_str) == Some("full") {
            ApprovalMode::Never
        } else {
            global_mode
        }
    })
}

/// The `computer_use` access verdict where no Computer Use service runs the stream's access gate
/// (`main/services/computer-use/access-gate.ts` without readiness): Never ask (Full mode), Always
/// allow, or a persisted chat grant skips the card; otherwise the once-per-chat
/// `computer-use-access` card asks (scopes: chat, always).
pub fn computer_use_access_need(
    stores: &PortableConfigStores,
    chats: Option<&ChatStore>,
    workspaces: &Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    chat_id: &str,
) -> ApprovalNeed {
    let settings_doc = stores.settings.load().ok();
    let settings_obj = settings_doc.as_ref().and_then(|d| d.get("settings"));
    let always_allow =
        settings_obj.and_then(|s| s.get("computerUseAlwaysAllow")).and_then(Value::as_bool) == Some(true);
    let chat_allowed = chats
        .and_then(|store| store.get_meta(chat_id).ok().flatten())
        .and_then(|meta| meta.get("computerUseAllowed").and_then(Value::as_bool))
        == Some(true);
    let ws_mode = computer_use_run_mode(stores, workspaces, chat_id);
    if ws_mode == ApprovalMode::Never || always_allow || chat_allowed {
        return ApprovalNeed::Allow;
    }
    ApprovalNeed::Ask(Box::new(ApprovalAsk {
        summary: aiden_computer_use::access_gate::COMPUTER_USE_ACCESS_SUMMARY.to_owned(),
        details: Some(aiden_json::json!({
            "kind": aiden_computer_use::contract::COMPUTER_USE_ACCESS_APPROVAL_KIND
        })),
        scopes: Some(aiden_computer_use::contract::COMPUTER_USE_ACCESS_SCOPES.to_vec()),
        rule_target: None,
    }))
}
