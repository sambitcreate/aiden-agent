//! What Quick Chat's own window gives its views: the chat, its models, and the main window's
//! services through the bridge.

use super::{MAX_BLUR_SUPPRESS_MS, QuickChatMainCommand, QuickChatWindow};
use crate::attachment_intake;
use crate::quick_chat::desktop_wiring::chat_from_store_object;
use crate::quick_chat::state::{
    CreateFirstMessageReq, FloatingChatState, FolderUse, PendingModelSaveOutcome, PendingSliderSaveOutcome,
    QuickChatAgentSlider, QuickChatAttachment, QuickChatChat, QuickChatHost, QuickChatModels, QuickChatProvider,
    QuickChatSettingsData, QuickChatWorkspace, StartGenerationReq, StartGenerationResult, expand_request_to_json,
    on_handoff_complete, quick_chat_slider, refuse_attach, slider_view,
};
use aiden_chats::application::{AttachFileAction, InspectAttachFilesResult};
use aiden_chats::store::{AppendMeta, FirstMessageChat};
use aiden_json::{Value, json};
use aiden_shell_core::quick_chat::{
    QuickChatExpandRequest, QuickChatExpandResult, QuickChatHandoffCompletePayload, QuickChatOpenSource,
    QuickChatWindowMode,
};
use aiden_shell_core::quick_chat_handlers::{
    QuickChatEventSender, QuickChatHandlerCore, QuickChatHandlerHooks, QuickChatWindowControlPort,
};
use aiden_ui::toast::ToastKind;
use aiden_ui::{Motion, Pal, Type};
use rune::Tx;
use std::sync::{Arc, Mutex, PoisonError};

impl QuickChatHost for QuickChatWindow {
    fn qc_state(&self) -> &FloatingChatState {
        &self.state
    }

    fn qc_state_mut(&mut self) -> &mut FloatingChatState {
        &mut self.state
    }

    fn qc_settings(&self) -> QuickChatSettingsData {
        self.bridge.snapshot().settings
    }

    fn qc_providers(&self) -> Vec<QuickChatProvider> {
        self.bridge.snapshot().providers
    }

    fn qc_workspaces(&self) -> Vec<QuickChatWorkspace> {
        self.bridge.snapshot().workspaces
    }

    fn qc_composer_keys(&self) -> aiden_kernel::composer_keys::ComposerKeys {
        self.bridge.snapshot().composer_keys
    }

    fn qc_look(&self) -> (Pal, Type, Motion) {
        self.bridge.snapshot().look.unwrap_or_else(|| {
            let applied =
                aiden_theme::apply(&aiden_theme::AppearanceConfig::default(), aiden_theme::SystemAppearance::default());
            (Pal::new(&applied), Type::of(&applied), Motion::new(false))
        })
    }

    fn qc_set_mode(&mut self, mode: QuickChatWindowMode) {
        self.apply_mode(mode);
    }

    fn qc_hide(&mut self) {
        self.hide_window(None);
    }

    fn qc_suppress_blur(&mut self, ms: u64) {
        self.suppress_blur_hide(i64::try_from(ms).unwrap_or(MAX_BLUR_SUPPRESS_MS));
    }

    fn qc_expand_to_main(&mut self, req: QuickChatExpandRequest) -> QuickChatExpandResult {
        // `app:navigate` answers "blocked" (root-view.tsx): the chat stays here, with its text.
        if let Some(reason) = self.bridge.snapshot().main_held {
            self.push_toast(ToastKind::Info, &reason);
            return QuickChatExpandResult { ok: false };
        }
        let tickets = self.bridge.tickets();
        let nav_target = Arc::new(Mutex::new(None::<String>));
        let nav_c = Arc::clone(&nav_target);

        struct WindowPort;
        impl QuickChatWindowControlPort for WindowPort {
            fn toggle_quick_chat(&self, _: QuickChatOpenSource) -> bool {
                true
            }
            fn hide_quick_chat(&self) {}
            fn set_quick_chat_mode(&self, _: QuickChatWindowMode) {}
            fn suppress_quick_chat_blur_hide(&self, _: Option<u64>) {}
            fn reset_quick_chat_blur_suppression(&self) {}
            fn notify_quick_chat_handoff_complete(&self, _: QuickChatHandoffCompletePayload) {}
        }
        struct WindowHooks {
            nav: Arc<Mutex<Option<String>>>,
        }
        impl QuickChatHandlerHooks for WindowHooks {
            fn navigate_main_window(&self, path: &str) -> Result<(), String> {
                *self.nav.lock().unwrap_or_else(PoisonError::into_inner) = Some(path.to_owned());
                Ok(())
            }
        }

        let could_not = match &req {
            QuickChatExpandRequest::Draft { .. } => "Could not open Aiden's main window.",
            QuickChatExpandRequest::Chat { .. } => "Could not expand chat into Aiden's main window.",
        };
        let core =
            QuickChatHandlerCore::new(Arc::new(WindowPort), Arc::clone(&tickets), Arc::new(WindowHooks { nav: nav_c }));
        let payload = expand_request_to_json(&req);
        let taken = core.expand_to_main(QuickChatEventSender::QuickChat, &payload);
        if !taken.is_ok_and(|res| res.ok) {
            self.qc_toast_error(could_not);
            return QuickChatExpandResult { ok: false };
        }
        let thinking_level = self.state.selected_model.thinking_level.clone();

        let handoff_payload = match &req {
            QuickChatExpandRequest::Draft { .. } => QuickChatHandoffCompletePayload::Draft,
            QuickChatExpandRequest::Chat { chat_id, .. } => {
                let _claimed = tickets.lock().unwrap_or_else(PoisonError::into_inner).claim_chat(chat_id);
                QuickChatHandoffCompletePayload::Chat { chat_id: chat_id.clone() }
            }
        };
        on_handoff_complete(self, handoff_payload);
        self.hide_window(None);
        self.bridge.send_to_main(QuickChatMainCommand::ExpandToMain { request: req, thinking_level }, true);
        QuickChatExpandResult { ok: true }
    }

    fn qc_create_no_workspace(&mut self) -> Result<QuickChatWorkspace, String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let saved = rt.workspaces.create_no_workspace()?;
        self.bridge.send_to_main(QuickChatMainCommand::ReloadWorkspaces, false);
        let saved_id = saved.get("id").and_then(Value::as_str).unwrap_or("default").to_owned();
        let name = saved.get("name").and_then(Value::as_str).unwrap_or(crate::workspaces::NO_WORKSPACE_NAME).to_owned();
        let fp = saved.get("folderPath").and_then(Value::as_str).unwrap_or_default().to_owned();
        Ok(QuickChatWorkspace { id: saved_id, name, folder_path: fp, no_workspace: true })
    }

    fn qc_new_chat_id(&self) -> String {
        match self.bridge.runtime() {
            Some(rt) => rt.chats.new_chat_id(),
            // The chat that asks for it is refused: "Aiden is still starting."
            None => String::new(),
        }
    }

    fn qc_create_with_first_message(&mut self, req: CreateFirstMessageReq) -> Result<QuickChatChat, String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let chats_dir = rt.paths.user_data.join("chats");
        crate::write_guard::check(&chats_dir.join("index.json"), &rt.paths);
        aiden_fs::ensure_private_directory(&chats_dir, aiden_fs::Existing::Harden, &rt.paths.home, &rt.paths.user_data)
            .map_err(|e| e.to_string())?;
        let msg_id = rt.ids.uuid();
        let mut message = json!({
            "id": msg_id,
            "role": "user",
            "content": req.content,
            "createdAt": rt.clock.now_ms() as f64,
        });
        if !req.attachments.is_empty() {
            let atts: Vec<Value> = req.attachments.iter().map(QuickChatAttachment::to_value).collect();
            if let Some(obj) = message.as_object_mut() {
                obj.insert("attachments", Value::Array(atts));
            }
        }
        let created = rt
            .chats
            .create_with_first_message(FirstMessageChat {
                id: req.draft_id.clone(),
                title: None,
                workspace_id: req.workspace_id.clone(),
                ephemeral: req.ephemeral,
                provider_id: Some(req.provider_id.clone()),
                model: Some(req.model.clone()),
                thinking_level: req.thinking_level.clone(),
                turn_id: msg_id.clone(),
                fingerprint: msg_id,
                message,
                assert_current: &|| Ok(()),
            })
            .map_err(|e| e.to_string())?;
        self.bridge.send_to_main(QuickChatMainCommand::ReloadChats, false);
        Ok(chat_from_store_object(&created))
    }

    fn qc_append_message(
        &mut self,
        chat_id: &str,
        content: &str,
        attachments: &[QuickChatAttachment],
    ) -> Result<QuickChatChat, String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let msg_id = rt.ids.uuid();
        let mut message = json!({
            "id": msg_id,
            "role": "user",
            "content": content,
            "createdAt": rt.clock.now_ms() as f64,
        });
        if !attachments.is_empty() {
            let atts: Vec<Value> = attachments.iter().map(QuickChatAttachment::to_value).collect();
            if let Some(obj) = message.as_object_mut() {
                obj.insert("attachments", Value::Array(atts));
            }
        }
        let updated = rt.chats.append_message(chat_id, &message, AppendMeta::default()).map_err(|e| e.to_string())?;
        Ok(chat_from_store_object(&updated))
    }

    fn qc_promote_ephemeral(&mut self, chat_id: &str) -> Result<Option<QuickChatChat>, String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let promoted = rt.chats.promote_ephemeral(chat_id).map_err(|e| e.to_string())?;
        self.bridge.send_to_main(QuickChatMainCommand::ReloadChats, false);
        Ok(promoted.as_ref().map(chat_from_store_object))
    }

    fn qc_attach_workspace(&mut self, chat_id: &str, workspace_id: &str) -> Result<Option<QuickChatChat>, String> {
        self.qc_attach_workspace_with(chat_id, workspace_id, None)
    }

    fn qc_attach_workspace_with(
        &mut self,
        chat_id: &str,
        workspace_id: &str,
        files: Option<AttachFileAction>,
    ) -> Result<Option<QuickChatChat>, String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let attached = crate::quick_chat::state::attach_quick_chat(&rt.chat_application, chat_id, workspace_id, files)?;
        self.bridge.send_to_main(QuickChatMainCommand::ReloadWorkspaces, false);
        self.bridge.send_to_main(QuickChatMainCommand::ReloadChats, false);
        Ok(Some(chat_from_store_object(&attached)))
    }

    fn qc_inspect_attach_files(&mut self, chat_id: &str) -> Result<InspectAttachFilesResult, String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        rt.chat_application.inspect_attach_files(chat_id)
    }

    fn qc_open_folder(&mut self, usage: FolderUse, tx: &mut Tx) {
        self.suppress_blur_hide(MAX_BLUR_SUPPRESS_MS);
        let options = rune::FileDialogOptions {
            title: "Open folder as workspace".to_owned(),
            ..rune::FileDialogOptions::default()
        };
        tx.open_folder(options, move |qc: &mut QuickChatWindow, answer, tx| {
            match answer.map_err(|_| "Could not open folder.".to_owned()).and_then(|folder| match folder {
                Some(folder) => qc.workspace_on(&folder).map(Some),
                None => Ok(None),
            }) {
                Ok(Some(target)) => qc.use_folder(usage, &target),
                Ok(None) => {}
                Err(message) if usage == FolderUse::Attach => refuse_attach(qc, message),
                Err(message) => qc.qc_toast_error(&message),
            }
            if usage == FolderUse::Target {
                tx.focus(crate::quick_chat::view::INPUT_KEY, false);
            }
        });
    }

    fn qc_toggle_voice(&mut self) {
        self.bridge.send_to_main(QuickChatMainCommand::ToggleVoice, false);
    }

    fn qc_remove_chat(&mut self, chat_id: &str) -> Result<(), String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        rt.chats.remove(chat_id).map_err(|e| e.to_string())?;
        self.bridge.send_to_main(QuickChatMainCommand::ReloadChats, false);
        Ok(())
    }

    fn qc_set_chat_model(
        &mut self,
        chat_id: &str,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
    ) -> PendingModelSaveOutcome {
        let Some(rt) = self.bridge.runtime() else {
            return PendingModelSaveOutcome::Immediate(Err("Aiden is still starting.".to_owned()));
        };
        let res = rt
            .chats
            .set_chat_model_selection(chat_id, provider_id, model, None, Some(thinking_level))
            .map(|obj| chat_from_store_object(&obj))
            .map_err(|e| e.to_string());
        PendingModelSaveOutcome::Immediate(res)
    }

    fn qc_set_agent_slider(&mut self, slider: QuickChatAgentSlider) -> PendingSliderSaveOutcome {
        let Some(rt) = self.bridge.runtime() else {
            return PendingSliderSaveOutcome::Immediate(Err("Aiden is still starting.".to_owned()));
        };
        // `settings:setAgentSlider`: the portable `config.json` the main window reads too.
        match crate::hosts::models::persist_agent_slider(&rt.stores, &slider_view(&slider), false) {
            Ok(saved) => {
                self.bridge.update_snapshot(|snap| {
                    snap.settings.agent_slider = saved.as_ref().map(quick_chat_slider);
                    Arc::make_mut(&mut snap.models).slider.clone_from(&saved);
                });
                self.bridge.send_to_main(QuickChatMainCommand::ReloadAgentSlider, false);
                PendingSliderSaveOutcome::Immediate(Ok(saved.as_ref().map_or(slider, quick_chat_slider)))
            }
            Err(e) => PendingSliderSaveOutcome::Immediate(Err(e)),
        }
    }

    fn qc_start_generation(&mut self, req: StartGenerationReq) -> StartGenerationResult {
        let last_msg = self
            .state
            .chat
            .as_ref()
            .and_then(|c| c.messages.last())
            .map(|m| (m.id.clone(), m.content.clone()))
            .unwrap_or_else(|| {
                let fallback_id =
                    self.bridge.runtime().map(|rt| rt.ids.uuid()).unwrap_or_else(|| req.stream_id.clone());
                (fallback_id, String::new())
            });
        self.turn_seen_live = false;
        self.pending_turn_start = true;
        self.state.active_stream_id = Some(req.stream_id.clone());
        self.bridge.send_to_main(
            QuickChatMainCommand::StartTurn {
                chat_id: req.chat_id,
                workspace_id: Some(req.workspace_id),
                provider_id: req.provider_id,
                model: req.model,
                thinking_level: req.thinking_level,
                text: last_msg.1,
                message_id: last_msg.0,
            },
            false,
        );
        StartGenerationResult { stream_id: req.stream_id, accepted: true, started: true, error: None }
    }

    fn qc_cancel_generation(&mut self, _stream_id: &str) {
        if let Some(chat_id) = self.state.chat.as_ref().map(|c| c.id.clone()) {
            self.bridge.send_to_main(QuickChatMainCommand::CancelTurn { chat_id }, false);
        }
    }

    fn qc_decide_approval(&mut self, reply: &aiden_feature_approvals::ApprovalReply) {
        self.bridge.send_to_main(QuickChatMainCommand::DecideApproval { reply: reply.clone() }, false);
    }

    fn qc_pick_attachments(&mut self) -> Vec<QuickChatAttachment> {
        Vec::new()
    }

    fn qc_models(&self) -> &QuickChatModels {
        &self.models
    }

    fn qc_refresh_models(&mut self) {
        self.models = self.bridge.snapshot().models;
    }

    fn qc_save_pinned_models(&mut self, pinned: Vec<String>) -> Result<Vec<String>, String> {
        self.save_model_preference("pinnedModels", &pinned)?;
        self.bridge.update_snapshot(|snap| {
            Arc::make_mut(&mut snap.models).preferences.pinned_models.clone_from(&pinned);
        });
        Ok(pinned)
    }

    fn qc_save_recent_models(&mut self, recent: Vec<String>) -> Result<(), String> {
        self.save_model_preference("recentModels", &recent)?;
        self.bridge.update_snapshot(|snap| {
            Arc::make_mut(&mut snap.models).preferences.recent_models = recent;
        });
        Ok(())
    }

    fn qc_open_settings(&mut self, section: &str) {
        // `quickChat:openSettings`: hide Quick Chat, then Settings opens in the main window.
        self.hide_window(None);
        self.bridge.send_to_main(QuickChatMainCommand::OpenSettings { section: section.to_owned() }, true);
    }

    fn qc_toast_error(&mut self, message: &str) {
        self.push_toast(ToastKind::Error, message);
    }

    fn qc_toast(&mut self, message: &str) {
        self.push_toast(ToastKind::Normal, message);
    }

    fn qc_toast_success(&mut self, message: &str) {
        self.push_toast(ToastKind::Success, message);
    }

    fn qc_platform(&self) -> aiden_core::Platform {
        aiden_core::Platform::current()
    }

    fn qc_compact_stage(&self) -> bool {
        self.bridge.compact_stage()
    }

    fn qc_now_ms(&self) -> i64 {
        self.bridge.now()
    }

    fn qc_viewport(&self) -> (f32, f32) {
        match self.bounds {
            Some(b) => (b.width as f32, b.height as f32),
            None => {
                let size = self.state.window_mode.stage_size();
                (size.width as f32, size.height as f32)
            }
        }
    }

    fn qc_open_attachment_picker(&mut self, tx: &mut Tx) -> bool {
        let Some(pick) = self.admit_files() else { return true };
        tx.open_files(
            rune::FileDialogOptions { title: "Attach files".to_owned(), ..rune::FileDialogOptions::default() },
            move |qc: &mut QuickChatWindow, result: rune::FileDialogFilesResult, _tx: &mut Tx| {
                let Ok(Some(paths)) = result else { return };
                qc.take_files(attachment_intake::read_quick_chat_pick(&pick, &paths));
            },
        );
        true
    }

    fn qc_read_files(&mut self, paths: &[std::path::PathBuf]) {
        if let Some(pick) = self.admit_files() {
            self.take_files(attachment_intake::read_quick_chat_pick(&pick, paths));
        }
    }

    fn qc_paste_image(&mut self, png: &[u8]) {
        if let Some(room) = self.room_for_files() {
            let read = attachment_intake::read_quick_chat_image(&self.bridge, png, room);
            self.take_files(read.map(|image| (image, None)));
        }
    }
}

impl QuickChatWindow {
    /// What the message still has room for; says so when it is full.
    fn room_for_files(&mut self) -> Option<attachment_intake::AttachmentRoom> {
        let room = attachment_intake::quick_chat_room(&self.state.attachments);
        if room.is_none() {
            self.push_toast(ToastKind::Info, attachment_intake::QUICK_CHAT_FULL);
        }
        room
    }

    fn admit_files(&mut self) -> Option<attachment_intake::AdmittedPick> {
        self.room_for_files()?;
        attachment_intake::admit_quick_chat_pick(&self.bridge, &self.state.attachments)
            .map_err(|error| self.push_toast(ToastKind::Error, &error))
            .ok()
    }

    /// Adds what was read to the message, or says why nothing was.
    fn take_files(&mut self, read: Result<(Vec<QuickChatAttachment>, Option<String>), String>) {
        match read {
            Ok((attachments, notice)) => {
                self.state.attachments.extend(attachments);
                if let Some(notice) = notice {
                    self.push_toast(ToastKind::Normal, &notice);
                }
            }
            Err(error) => self.push_toast(ToastKind::Error, &error),
        }
    }
}
