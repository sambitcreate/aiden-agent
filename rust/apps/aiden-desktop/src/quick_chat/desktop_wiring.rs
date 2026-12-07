//! Desktop wiring for Quick Chat: implements [`QuickChatHost`] for [`App`] over the shared
//! desktop chat stores, workspaces, providers, settings, and turn runner (zero second copy),
//! plus window toggle/hide/mode/handoff via `aiden_shell_core::quick_chat_handlers`.

use std::sync::{Arc, Mutex};

use aiden_chats::store::{AppendMeta, FirstMessageChat};
use aiden_json::{Object, Value, json};
use aiden_shell_core::quick_chat::{
    NextModeInput, QuickChatDefaultPersistence, QuickChatExpandRequest, QuickChatExpandResult,
    QuickChatHandoffCompletePayload, QuickChatOpenSource, QuickChatWindowMode, parse_quick_chat_default_persistence,
    resolve_next_quick_chat_mode,
};
use aiden_shell_core::quick_chat_handlers::{
    DesktopHandoffTicketStore, QuickChatEventSender, QuickChatHandlerCore, QuickChatHandlerHooks,
    QuickChatWindowControlPort,
};
use aiden_shell_core::route::Route;
use aiden_ui::{Motion, Pal, Type};

use crate::app::App;
use crate::hosts::kit;
use crate::quick_chat::state::{
    CreateFirstMessageReq, FloatingChatState, PendingModelSaveOutcome, PendingSliderSaveOutcome, QuickChatAgentSlider,
    QuickChatAgentSliderStop, QuickChatAttachment, QuickChatChat, QuickChatHost, QuickChatMessage, QuickChatProvider,
    QuickChatSettingsData, QuickChatWorkspace, StartGenerationReq, StartGenerationResult, expand_request_to_json,
    on_handoff_complete,
};

/// Parse a `ChatStore` JSON `Object` into a [`QuickChatChat`].
pub fn chat_from_store_object(obj: &Object) -> QuickChatChat {
    let id = obj.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    let workspace_id = obj.get("workspaceId").and_then(Value::as_str).unwrap_or("default").to_owned();
    let ephemeral = obj.get("ephemeral").and_then(Value::as_bool) == Some(true);
    let title = obj.get("title").and_then(Value::as_str).unwrap_or_default().to_owned();
    let provider_id = obj.get("providerId").and_then(Value::as_str).unwrap_or_default().to_owned();
    let model = obj.get("model").and_then(Value::as_str).unwrap_or_default().to_owned();
    let thinking_level = obj.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned);
    let created_at = obj.get("createdAt").and_then(Value::as_f64).unwrap_or(0.0) as i64;
    let updated_at = obj.get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0) as i64;
    let messages = obj
        .get("messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .map(|m| QuickChatMessage {
                    id: m.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    role: m.get("role").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    content: m.get("content").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    created_at: m.get("createdAt").and_then(Value::as_f64).unwrap_or(0.0) as i64,
                })
                .collect()
        })
        .unwrap_or_default();
    QuickChatChat {
        id,
        workspace_id,
        ephemeral,
        title,
        provider_id,
        model,
        thinking_level,
        messages,
        created_at,
        updated_at,
    }
}

/// Toggle the Quick Chat secondary window (`CommandId::QuickChatToggle` / global shortcut / IPC).
pub fn toggle(s: &mut App, source: QuickChatOpenSource) -> bool {
    let will_show = !s.quick_chat_bridge.is_visible();
    s.quick_chat_bridge.send_to_window(crate::quick_chat::window::QuickChatWindowCommand::Toggle(source));
    will_show
}

/// Build the Rune `ConfiguredWindowOptions` for the Quick Chat floating window (`shell.md` §1.3).
#[must_use]
pub fn quick_chat_window_options(mode: QuickChatWindowMode) -> rune::ConfiguredWindowOptions {
    let _size = mode.stage_size();
    rune::WindowOptions::launcher_panel()
}

/// Show the Quick Chat secondary window (`WindowOptions::launcher_panel()`).
pub fn show(s: &mut App) {
    s.quick_chat_bridge.send_to_window(crate::quick_chat::window::QuickChatWindowCommand::Show);
}

/// Hide the Quick Chat secondary window, resetting `starter-popover` back to `starter` while
/// preserving `modal`.
pub fn hide(s: &mut App) {
    s.quick_chat_bridge.send_to_window(crate::quick_chat::window::QuickChatWindowCommand::Hide);
}

/// Forward a blur event to the Quick Chat secondary window, honoring `quickChatKeepOpenOnBlur`
/// and suppression.
pub fn handle_blur(s: &mut App) {
    s.quick_chat_bridge.send_to_window(crate::quick_chat::window::QuickChatWindowCommand::Blur);
}

/// Drain commands from the Quick Chat secondary window and mirror the shared desktop turn runner
/// (`s.turns.live`) and host snapshot into `s.quick_chat_bridge` each frame.
pub fn sync_live_turn(s: &mut App) {
    crate::quick_chat::window::sync_main_bridge(s);
}

impl QuickChatHost for App {
    fn qc_state(&self) -> &FloatingChatState {
        &self.quick_chat
    }

    fn qc_state_mut(&mut self) -> &mut FloatingChatState {
        &mut self.quick_chat
    }

    fn qc_settings(&self) -> QuickChatSettingsData {
        let app = self.settings.as_ref();
        let default_persistence = app
            .as_ref()
            .and_then(|s| s.extra.get("quickChatDefaultPersistence"))
            .and_then(Value::as_str)
            .and_then(parse_quick_chat_default_persistence)
            .or(Some(QuickChatDefaultPersistence::Ephemeral));
        let keep_open =
            app.as_ref().and_then(|s| s.extra.get("quickChatKeepOpenOnBlur")).and_then(Value::as_bool) != Some(false);
        let agent_slider =
            app.as_ref().and_then(|s| s.extra.get("agentSlider")).and_then(Value::as_object).map(|obj| {
                let home_stop_id = obj.get("homeStopId").and_then(Value::as_str).unwrap_or("quick").to_owned();
                let stops = obj
                    .get("stops")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_object)
                            .map(|st| QuickChatAgentSliderStop {
                                id: st.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
                                label: st.get("label").and_then(Value::as_str).unwrap_or_default().to_owned(),
                                provider_id: st.get("providerId").and_then(Value::as_str).map(str::to_owned),
                                model: st.get("model").and_then(Value::as_str).map(str::to_owned),
                                thinking_level: st.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                QuickChatAgentSlider { home_stop_id, stops }
            });
        QuickChatSettingsData {
            last_provider_id: app.as_ref().and_then(|s| s.last_provider_id.clone()),
            last_model: app.as_ref().and_then(|s| s.last_model.clone()),
            last_thinking_level: app.as_ref().and_then(|s| s.last_thinking_level.clone()),
            quick_chat_default_persistence: default_persistence,
            quick_chat_keep_open_on_blur: keep_open,
            last_workspace_id: app.as_ref().and_then(|s| s.last_workspace_id.clone()),
            agent_slider,
        }
    }

    fn qc_providers(&self) -> Vec<QuickChatProvider> {
        self.providers
            .list
            .iter()
            .map(|p| QuickChatProvider {
                id: p.id.clone(),
                label: p.label.clone(),
                models: p.models.clone(),
                needs_key: p.needs_key,
                has_key: p.has_key,
            })
            .collect()
    }

    fn qc_workspaces(&self) -> Vec<QuickChatWorkspace> {
        self.workspaces
            .iter()
            .map(|w| QuickChatWorkspace {
                id: w.id.clone(),
                name: w.name.clone(),
                folder_path: w.folder_path.clone().unwrap_or_default(),
                no_workspace: w.no_workspace,
            })
            .collect()
    }

    fn qc_look(&self) -> (Pal, Type, Motion) {
        kit(self)
    }

    fn qc_set_mode(&mut self, mode: QuickChatWindowMode) {
        let decision = resolve_next_quick_chat_mode(NextModeInput {
            current_mode: self.quick_chat.window_mode,
            requested_mode: mode,
            is_visible: self.quick_chat.visible,
        });
        self.quick_chat.window_mode = decision.mode;
    }

    fn qc_hide(&mut self) {
        hide(self);
    }

    fn qc_suppress_blur(&mut self, ms: u64) {
        self.quick_chat.suppress_blur_until_ms = self.now() + ms as i64;
    }

    fn qc_expand_to_main(&mut self, req: QuickChatExpandRequest) -> QuickChatExpandResult {
        // Run through the canonical `QuickChatHandlerCore` + `DesktopHandoffTicketStore`.
        let tickets = Arc::new(Mutex::new(DesktopHandoffTicketStore::new()));
        let nav_target = Arc::new(Mutex::new(None::<String>));
        let nav_c = Arc::clone(&nav_target);

        struct DesktopPort;
        impl QuickChatWindowControlPort for DesktopPort {
            fn toggle_quick_chat(&self, _: QuickChatOpenSource) -> bool {
                true
            }
            fn hide_quick_chat(&self) {}
            fn set_quick_chat_mode(&self, _: QuickChatWindowMode) {}
            fn suppress_quick_chat_blur_hide(&self, _: Option<u64>) {}
            fn reset_quick_chat_blur_suppression(&self) {}
            fn notify_quick_chat_handoff_complete(&self, _: QuickChatHandoffCompletePayload) {}
        }
        struct DesktopHooks {
            nav: Arc<Mutex<Option<String>>>,
        }
        impl QuickChatHandlerHooks for DesktopHooks {
            fn navigate_main_window(&self, path: &str) -> Result<(), String> {
                *self.nav.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.to_owned());
                Ok(())
            }
        }

        let core = QuickChatHandlerCore::new(
            Arc::new(DesktopPort),
            Arc::clone(&tickets),
            Arc::new(DesktopHooks { nav: nav_c }),
        );
        let payload = expand_request_to_json(&req);
        let Ok(res) = core.expand_to_main(QuickChatEventSender::QuickChat, &payload) else {
            return QuickChatExpandResult { ok: false };
        };
        if !res.ok {
            return res;
        }

        match req {
            QuickChatExpandRequest::Draft { workspace_id, text, .. } => {
                self.navigate(Route::Home);
                if !workspace_id.is_empty() && workspace_id != "default" {
                    self.composer_snap.active_workspace_id = Some(workspace_id);
                }
                self.composer.edit = rune::TextEdit::new(&text);
                on_handoff_complete(self, QuickChatHandoffCompletePayload::Draft);
                hide(self);
                self.sync();
            }
            QuickChatExpandRequest::Chat { chat_id, draft_text, .. } => {
                // Claim the ticket and navigate main window to the active chat WITHOUT cancelling its turn!
                let _claimed = tickets.lock().unwrap_or_else(|e| e.into_inner()).claim_chat(&chat_id);
                self.navigate(Route::Chat { chat_id: chat_id.clone() });
                if let Some(draft) = draft_text {
                    self.composer.edit = rune::TextEdit::new(&draft);
                }
                on_handoff_complete(self, QuickChatHandoffCompletePayload::Chat { chat_id });
                hide(self);
                self.sync();
            }
        }
        QuickChatExpandResult { ok: true }
    }

    fn qc_create_no_workspace(&mut self) -> Result<QuickChatWorkspace, String> {
        let ws = crate::workspaces::create_no_workspace(self)?;
        self.reload_workspaces();
        let id = ws.get("id").and_then(Value::as_str).unwrap_or("default").to_owned();
        let name = ws.get("name").and_then(Value::as_str).unwrap_or("No workspace").to_owned();
        let folder_path = ws.get("folderPath").and_then(Value::as_str).unwrap_or_default().to_owned();
        Ok(QuickChatWorkspace { id, name, folder_path, no_workspace: true })
    }

    fn qc_create_with_first_message(&mut self, req: CreateFirstMessageReq) -> Result<QuickChatChat, String> {
        // A profile that never saved a chat has no `<userData>/chats` yet: initialize it on demand,
        // as `workspaces::create_chat` does for the main window.
        let chats_dir = self.paths.user_data.join("chats");
        crate::write_guard::check(&chats_dir.join("index.json"), &self.paths);
        aiden_fs::ensure_private_directory(
            &chats_dir,
            aiden_fs::Existing::Harden,
            &self.paths.home,
            &self.paths.user_data,
        )
        .map_err(|e| e.to_string())?;
        let msg_id = self.env.ids.uuid();
        let mut message = json!({
            "id": msg_id,
            "role": "user",
            "content": req.content,
            "createdAt": self.now() as f64,
        });
        if !req.attachments.is_empty() {
            let atts: Vec<Value> = req.attachments.iter().map(QuickChatAttachment::to_value).collect();
            if let Some(obj) = message.as_object_mut() {
                obj.insert("attachments", Value::Array(atts));
            }
        }
        let created = self
            .services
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
        self.reload_chats();
        Ok(chat_from_store_object(&created))
    }

    fn qc_append_message(
        &mut self,
        chat_id: &str,
        content: &str,
        attachments: &[QuickChatAttachment],
    ) -> Result<QuickChatChat, String> {
        let msg_id = self.env.ids.uuid();
        let mut message = json!({
            "id": msg_id,
            "role": "user",
            "content": content,
            "createdAt": self.now() as f64,
        });
        if !attachments.is_empty() {
            let atts: Vec<Value> = attachments.iter().map(QuickChatAttachment::to_value).collect();
            if let Some(obj) = message.as_object_mut() {
                obj.insert("attachments", Value::Array(atts));
            }
        }
        let updated =
            self.services.chats.append_message(chat_id, &message, AppendMeta::default()).map_err(|e| e.to_string())?;
        Ok(chat_from_store_object(&updated))
    }

    fn qc_promote_ephemeral(&mut self, chat_id: &str) -> Result<Option<QuickChatChat>, String> {
        let promoted = self.services.chats.promote_ephemeral(chat_id).map_err(|e| e.to_string())?;
        self.reload_chats();
        self.sync();
        Ok(promoted.as_ref().map(chat_from_store_object))
    }

    fn qc_attach_workspace(&mut self, chat_id: &str, workspace_id: &str) -> Result<Option<QuickChatChat>, String> {
        let moved = self.services.chats.move_to_workspace(chat_id, workspace_id).map_err(|e| e.to_string())?;
        self.reload_chats();
        self.sync();
        Ok(moved.as_ref().map(chat_from_store_object))
    }

    fn qc_remove_chat(&mut self, chat_id: &str) -> Result<(), String> {
        self.services.chats.remove(chat_id).map_err(|e| e.to_string())?;
        self.reload_chats();
        self.sync();
        Ok(())
    }

    fn qc_set_chat_model(
        &mut self,
        chat_id: &str,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
    ) -> PendingModelSaveOutcome {
        let res = self
            .services
            .chats
            .set_chat_model_selection(chat_id, provider_id, model, None, Some(thinking_level))
            .map(|obj| chat_from_store_object(&obj))
            .map_err(|e| e.to_string());
        PendingModelSaveOutcome::Immediate(res)
    }

    fn qc_set_agent_slider(&mut self, slider: QuickChatAgentSlider) -> PendingSliderSaveOutcome {
        let stops: Vec<Value> = slider
            .stops
            .iter()
            .map(|s| {
                let mut o = Object::new();
                o.insert("id", s.id.clone().into());
                o.insert("label", s.label.clone().into());
                if let Some(p) = &s.provider_id {
                    o.insert("providerId", p.clone().into());
                }
                if let Some(m) = &s.model {
                    o.insert("model", m.clone().into());
                }
                if let Some(l) = &s.thinking_level {
                    o.insert("thinkingLevel", l.clone().into());
                }
                Value::Object(o)
            })
            .collect();
        let mut patch = Object::new();
        patch.insert(
            "agentSlider",
            json!({
                "version": 1,
                "homeStopId": slider.home_stop_id,
                "stops": stops,
            }),
        );
        match self.services.stores.patch_settings(patch) {
            Ok(_) => {
                self.reload_agent_slider();
                PendingSliderSaveOutcome::Immediate(Ok(slider))
            }
            Err(e) => PendingSliderSaveOutcome::Immediate(Err(e.to_string())),
        }
    }

    fn qc_start_generation(&mut self, req: StartGenerationReq) -> StartGenerationResult {
        let last_msg = self
            .quick_chat
            .chat
            .as_ref()
            .and_then(|c| c.messages.last())
            .map(|m| (m.id.clone(), m.content.clone()))
            .unwrap_or_else(|| (self.env.ids.uuid(), String::new()));
        match self.start_quick_chat_turn(
            &req.chat_id,
            Some(&req.workspace_id),
            &req.provider_id,
            &req.model,
            req.thinking_level.as_deref(),
            &last_msg.1,
            &last_msg.0,
        ) {
            Ok(stream_id) => {
                self.quick_chat.active_stream_id = Some(stream_id.clone());
                StartGenerationResult { stream_id, accepted: true, started: true, error: None }
            }
            Err(err) => {
                StartGenerationResult { stream_id: req.stream_id, accepted: false, started: false, error: Some(err) }
            }
        }
    }

    fn qc_cancel_generation(&mut self, _stream_id: &str) {
        if let Some(chat_id) = self.quick_chat.chat.as_ref().map(|c| c.id.clone()) {
            self.cancel_chat_turn(&chat_id);
        }
    }

    fn qc_pick_attachments(&mut self) -> Vec<QuickChatAttachment> {
        Vec::new()
    }

    fn qc_open_attachment_picker(&mut self, tx: &mut rune::Tx) -> bool {
        tx.open_files(
            rune::FileDialogOptions { title: "Attach files".to_owned(), ..rune::FileDialogOptions::default() },
            |s: &mut App, result: rune::FileDialogFilesResult, _tx: &mut rune::Tx| {
                let Ok(Some(paths)) = result else { return };
                for path in &paths {
                    match crate::hosts::composer::read_attachment(path) {
                        Ok(att) => s.quick_chat.attachments.push(QuickChatAttachment {
                            id: att.id,
                            name: att.name.to_string(),
                            mime_type: att.mime_type,
                            size: att.size as u64,
                            text: att.text.map(|t| t.to_string()),
                            kind: if matches!(att.kind, aiden_protocol::AttachmentKind::Image) {
                                "image".to_owned()
                            } else {
                                "text".to_owned()
                            },
                            data: att.data,
                        }),
                        Err(error) => s.toast_error_now(&error, None),
                    }
                }
            },
        );
        true
    }
}

/// Synchronize Quick Chat state when settings/workspaces/providers refresh.
pub fn refresh_quick_chat(s: &mut App) {
    crate::quick_chat::window::sync_main_bridge(s);
    s.quick_chat_bridge.send_to_window(crate::quick_chat::window::QuickChatWindowCommand::Refresh);
}
