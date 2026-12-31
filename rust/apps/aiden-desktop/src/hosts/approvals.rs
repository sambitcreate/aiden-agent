//! `ApprovalsHost`: the approval card's state and the decision it sends to the gate.

use aiden_composer_core::keys::ShortcutTarget;
use aiden_feature_approvals::{ApprovalReply, ApprovalsHost, ApprovalsState, Decision, LiveVoiceApprovalMode};
use aiden_feature_settings::computer_use::{self, ComputerUseAsker, ComputerUseWork};
use aiden_generation_core::contracts::GenerationOwnerKind;
use aiden_live::live_chat_approvals::LiveApprovalVoiceHint;
use aiden_remote_proto::dto::{ApprovalDecision as RemoteApprovalDecision, ApprovalScope as RemoteApprovalScope};
use aiden_shared::tool_approval_scope::ToolApprovalScope;

use crate::app::App;

impl ApprovalsHost for App {
    fn appearance(&self) -> Option<&aiden_theme::AppliedAppearance> {
        Some(&self.applied)
    }
    /// The card of the chat on screen: a chat of a paired computer has its own.
    fn approvals(&self) -> &ApprovalsState {
        self.remote_approvals().unwrap_or(&self.approvals)
    }
    fn approvals_mut(&mut self) -> &mut ApprovalsState {
        if self.remote_approvals().is_some() { &mut self.peers.remote_ui.approvals } else { &mut self.approvals }
    }
    fn send_form_fill_decision(&mut self, reply: &ApprovalReply, excluded_orders: &[usize]) {
        if self.remote_approvals().is_some_and(|state| state.waits_for(&reply.approval_id)) {
            crate::remote_chat::answer_approval(self, reply, excluded_orders);
        } else {
            self.send_decision(reply);
        }
    }
    fn send_decision(&mut self, reply: &ApprovalReply) {
        if self.remote_approvals().is_some_and(|state| state.waits_for(&reply.approval_id)) {
            crate::remote_chat::answer_approval(self, reply, &[]);
            return;
        }
        let is_remote = self
            .turns
            .approval_owners
            .get(&reply.approval_id)
            .is_some_and(|owner| owner.kind == GenerationOwnerKind::Remote);
        // An owed turn's card is a host card in TS (no window owns the run): the window answers it
        // through `remote:respondApprovalFromHost` → `decideOwedTurnApproval`, with its checks.
        let is_owed = self.services.owed_runs.owns_prompt(&self.services.host_runs, &reply.approval_id);
        if is_remote || is_owed {
            // `remote:respondApprovalFromHost`: route paired-phone approvals through
            // `StreamService::respond_approval_from_host` so chat-id, expiry, and scope checks
            // run before settling the gate. A card the stream service does not hold falls through
            // to `decideOwedTurnApproval`, which answers only an owed turn's card.
            let decision = match reply.decision {
                Decision::Allow => RemoteApprovalDecision::Allow,
                Decision::Deny => RemoteApprovalDecision::Deny,
            };
            let scope = match (reply.decision, reply.scope) {
                (Decision::Allow, Some(ToolApprovalScope::Once)) => Some(RemoteApprovalScope::Once),
                (Decision::Allow, Some(ToolApprovalScope::Chat)) => Some(RemoteApprovalScope::Chat),
                (Decision::Allow, Some(ToolApprovalScope::Always)) => Some(RemoteApprovalScope::Always),
                _ => None,
            };
            // The card's own chat: the open chat's card, else the background chat whose card
            // holds this approval (`chat-pane.tsx` answers with the pane's `chatId`).
            let holds = |state: &ApprovalsState| state.waits_for(&reply.approval_id);
            let chat_id = if holds(&self.approvals) {
                self.open_chat_id().map(str::to_owned)
            } else {
                self.approvals_by_chat.iter().find(|(_, state)| holds(state)).map(|(id, _)| id.clone())
            };
            let resolved = chat_id.as_deref().is_some_and(|cid| {
                self.services.remote.respond_approval_from_host(cid, &reply.approval_id, decision, scope)
            });
            self.turns.approval_owners.remove(&reply.approval_id);
            if resolved {
                self.services.ui.send(crate::app::UiEvent::Turns(crate::turns::Event::Approved {
                    approval_id: reply.approval_id.clone(),
                    settled: true,
                }));
            } else {
                // `remote:respondApprovalFromHost` throws "This approval is no longer available."
                // (wrong chat, expired, or already answered); `decideApproval` drops a remote
                // card and toasts the error instead of keeping it for a retry.
                for state in std::iter::once(&mut self.approvals).chain(self.approvals_by_chat.values_mut()) {
                    state.drop_unavailable(&reply.approval_id);
                }
                self.toast_error_now("This approval is no longer available.", None);
            }
            return;
        }
        self.decide(reply);
    }
    fn shortcut_target(&self, focused: Option<&str>) -> ShortcutTarget {
        let message_box = focused.is_some_and(|f| f.ends_with(aiden_feature_composer::COMPOSER_INPUT_KEY));
        ShortcutTarget {
            reserved_surface: false,
            editable: message_box || crate::commands::is_text_field(focused),
            message_box,
            overlay_open: aiden_feature_composer::ComposerHost::overlay_open(self),
        }
    }
    fn message_drafts(&self) -> Vec<String> {
        let staged = if self.composer.has_staged_items() { "attached" } else { "" };
        vec![self.composer.edit.text.clone(), staged.to_owned()]
    }
    fn computer_use_readiness(&self) -> aiden_feature_approvals::ComputerUseReadinessState {
        self.services.computer_use.readiness_state()
    }
    fn computer_use_host_kind(&self) -> aiden_feature_approvals::ComputerUseHostKind {
        if crate::peers::parse_peer_route(&self.route().path()).is_some() {
            aiden_feature_approvals::ComputerUseHostKind::Remote
        } else {
            aiden_feature_approvals::ComputerUseHostKind::Local
        }
    }
    fn computer_use_checking(&self) -> bool {
        self.settings_ui.computer_use.refresh.refreshing
    }
    fn computer_use_check_again(&mut self) {
        computer_use::start(self, ComputerUseWork::Refresh(ComputerUseAsker::Card));
    }
    fn computer_use_requesting_permissions(&self) -> bool {
        self.settings_ui.computer_use.requesting
    }
    fn computer_use_permission_request_error(&self) -> Option<&str> {
        self.settings_ui.computer_use.request_error.as_deref()
    }
    fn computer_use_request_permissions(&mut self) {
        computer_use::start(self, ComputerUseWork::RequestPermissions(ComputerUseAsker::Card));
    }
    fn approval_disabled_reason(&self) -> Option<&str> {
        if crate::peers::active_peer_route(self).is_some()
            && let Some(pane) = self.peers.remote_ui.pane.as_ref()
        {
            if let Some(refusal) = pane.approval_refusal.as_deref() {
                return Some(refusal);
            }
            if pane.run.run_id.is_none() {
                return Some("Waiting for the run on that computer.");
            }
        }
        None
    }
    fn window_height(&self) -> Option<f32> {
        Some(self.viewport().1)
    }
    fn approval_repeat_nudge(&self) -> Option<u32> {
        let pending = self.approvals.pending.as_ref()?;
        if !pending.auto_would_judge || !self.providers.loaded || crate::peers::active_peer_route(self).is_some() {
            return None;
        }
        // The tally is checked before the workspace's record is read, as this runs on every draw.
        let workspace_id = crate::workspaces::effective_composer_workspace_id(self)?;
        let allows = self.turns.workspace_allows.count(&workspace_id, &pending.tool_name);
        if allows < aiden_feature_approvals::repeat_nudge::WORKSPACE_REPEAT_THRESHOLD {
            return None;
        }
        let settings = self.settings.as_ref()?;
        let settings = aiden_json::json!({
            "approvalMode": settings.approval_mode.clone(),
            "approvalModeOrigin": settings.approval_mode_origin.clone(),
        });
        let usable_judge = self.providers.list.iter().any(|provider| {
            aiden_provider_prefs::model_picker_data::is_usable(provider)
                && !aiden_acp::shared::is_acp_harness_provider(&provider.id)
        });
        let workspace = crate::workspace_folder::workspace_record_value(self, &workspace_id)?;
        aiden_feature_approvals::repeat_nudge::workspace_repeat_nudge(
            &self.turns.workspace_allows,
            pending,
            &aiden_feature_approvals::repeat_nudge::RepeatNudgeContext {
                settings: &settings,
                usable_judge,
                workspace_id: &workspace_id,
                workspace: &workspace,
            },
        )
    }
    fn switch_to_auto(&mut self) {
        use aiden_feature_approvals::repeat_nudge::{SWITCH_TO_AUTO_FAILED, SWITCHED_TO_AUTO};
        match self.services.settings.set(&aiden_json::json!({ "approvalMode": "auto" })) {
            Ok(_) => {
                self.reload_settings();
                self.toast_now(aiden_ui::toast::ToastKind::Success, SWITCHED_TO_AUTO, None);
            }
            Err(_) => self.toast_error_now(SWITCH_TO_AUTO_FAILED, None),
        }
    }
    fn approval_live_voice(&self) -> Option<LiveVoiceApprovalMode> {
        // Live reads out this computer's approvals only.
        if self.remote_approvals().is_some() {
            return None;
        }
        let approval_id = self.approvals.pending.as_ref().map(|pending| pending.approval_id.as_str());
        match self.live.voice_approvals.voice_hint(approval_id)? {
            LiveApprovalVoiceHint::Voice => Some(LiveVoiceApprovalMode::Voice),
            LiveApprovalVoiceHint::Tap => Some(LiveVoiceApprovalMode::Tap),
        }
    }
}

impl App {
    /// The approval card's state of the paired computer's chat on screen.
    pub(crate) fn remote_approvals(&self) -> Option<&ApprovalsState> {
        let shown = crate::peers::active_peer_route(self).is_some() && self.peers.remote_ui.pane.is_some();
        shown.then_some(&self.peers.remote_ui.approvals)
    }

    /// Counts one plain "Allow once" of a card Auto would have judged (`chat-pane.tsx`'s
    /// `noteWorkspaceAllow`), before the settled card is dropped.
    pub(crate) fn note_workspace_allow(&mut self, approval_id: &str) {
        let allowed_once = |state: &ApprovalsState| {
            let pending = state.pending.as_ref().filter(|pending| pending.approval_id == approval_id)?;
            let aiden_feature_approvals::ReplyState::Deciding(reply) = state.reply.state() else { return None };
            (pending.auto_would_judge && reply.decision == Decision::Allow && reply.scope.is_none())
                .then(|| pending.tool_name.clone())
        };
        let (tool_name, workspace_id) = if let Some(tool) = allowed_once(&self.approvals) {
            (tool, crate::workspaces::effective_composer_workspace_id(self))
        } else {
            let Some((chat_id, tool)) =
                self.approvals_by_chat.iter().find_map(|(id, state)| Some((id.clone(), allowed_once(state)?)))
            else {
                return;
            };
            let meta = self.services.chats.get_meta(&chat_id).ok().flatten();
            let workspace = meta.as_ref().and_then(|meta| meta.get("workspaceId")).and_then(aiden_json::Value::as_str);
            (tool, workspace.map(str::to_owned))
        };
        if let Some(workspace_id) = workspace_id {
            self.turns.workspace_allows.note(&workspace_id, &tool_name);
        }
    }
}
