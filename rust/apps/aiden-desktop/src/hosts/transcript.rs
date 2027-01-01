//! `TranscriptSource`, `TranscriptActions`, `TranscriptClock` and `TranscriptHost`: the
//! transcript's read-only snapshot, its effects and the provider-failure card actions.

use std::sync::Arc;

use aiden_composer_core::text_quotes::TextQuoteInput;
use aiden_feature_bots_pages::transcript_rows::BotTranscriptRow;
use aiden_feature_transcript::mcp_app_frame::{McpAppCalls, McpAppChat, McpAppEnvironment};
use aiden_feature_transcript::{
    TranscriptActions, TranscriptClock, TranscriptHost, TranscriptSnapshot, TranscriptSource, TranscriptUi,
};
use aiden_markdown::MarkdownTheme;
use aiden_protocol::ChatMessage;
use aiden_shared::provider_failure::ProviderFailureAction;
use aiden_shell_core::route::Route;
use aiden_transcript_core::effects::TranscriptEffect;
use rune::{El, Tx};

use crate::app::App;
use crate::composer::chips;
use crate::turns::rollback::TurnPlace;

pub(crate) mod open;
pub(crate) use open::OpenedTranscripts;
pub(crate) use open::transcript_messages;
mod pressure;
pub(crate) use pressure::{PricedContext, weight};

impl TranscriptSource for App {
    fn transcript(&self) -> &TranscriptSnapshot {
        // NOTE O-peers3: a remote chat draws its host's transcript in the shared list.
        crate::remote_chat::transcript(self).unwrap_or(&self.transcript)
    }

    fn live_timeline(&self) -> Option<&aiden_protocol::GenerationTimeline> {
        TranscriptSource::transcript(self).timeline.as_ref()
    }

    fn transcript_find_revision(&self) -> Option<u64> {
        Some(self.transcript_find_rev)
    }
}

impl TranscriptActions for App {
    fn transcript_effect(&mut self, effect: TranscriptEffect, tx: &mut Tx) {
        if crate::remote_chat::transcript_effect(self, &effect, tx) {
            return;
        }
        match effect {
            TranscriptEffect::CopyText(text) => tx.copy(text),
            TranscriptEffect::OpenLink(url) => {
                if let Err(e) = crate::links::open_external(self, &url) {
                    self.toast_error_now("The link could not be opened.", Some(&e));
                }
            }
            TranscriptEffect::LoadTranscriptImage(url) => self.load_transcript_image(&url),
            TranscriptEffect::ResumeInterrupted { .. } => {
                if let Some(interrupted) = self.transcript.interrupted.as_mut() {
                    interrupted.busy = true;
                    self.bump_transcript_find_rev();
                }
                if let Err(err) = self.send_message(crate::turns::interrupted::RESUME_TURN) {
                    if let Some(interrupted) = self.transcript.interrupted.as_mut() {
                        interrupted.busy = false;
                        self.bump_transcript_find_rev();
                    }
                    self.toast_error_now(&err, None);
                }
            }
            TranscriptEffect::Image { chat_id, attachment_id, action } => {
                crate::image_actions::run(self, &chat_id, &attachment_id, action);
            }
            // `forkFromTranscript` (`chat-pane.tsx`): a toast either way.
            TranscriptEffect::Fork { chat_id, message_id, position } => {
                match crate::turns::fork::fork_or_duplicate(self, &chat_id, Some((&message_id, position))) {
                    Ok(_) => {
                        let toast = if position == aiden_transcript_core::effects::ForkPosition::Before {
                            "Forked — edit your message and send"
                        } else {
                            "Chat forked"
                        };
                        self.toast_now(aiden_ui::toast::ToastKind::Success, toast, None);
                    }
                    Err(err) => self.toast_error_now(&err, None),
                }
            }
            TranscriptEffect::ForkWithSummary { chat_id, message_id, position } => {
                crate::chat_copy_export::open_fork_summary_dialog(self, chat_id, message_id, position, tx);
            }
            _ => {}
        }
    }

    fn subscribe_command_output(
        &mut self,
        stream_id: &str,
        tool_call_id: &str,
    ) -> aiden_feature_transcript::command_output_panel::CommandOutputSubscription {
        let turn_shown = self.turns.live.values().any(|live| live.stream_id.as_deref() == Some(stream_id));
        self.services.command_output.subscribe(stream_id, tool_call_id, turn_shown)
    }

    fn save_document(&mut self, attachment: &aiden_protocol::Attachment, _tx: &mut Tx) {
        crate::image_actions::save_pdf(self, attachment);
    }

    fn activity_file_action(
        &mut self,
        action: aiden_ui::components::file_actions::FileAction,
        path: &str,
        tx: &mut Tx,
    ) {
        self.run_activity_file_action(action, path, tx);
    }

    fn link_opener_effect(&mut self, effect: aiden_browser::link_opener::LinkOpenerEffect, tx: &mut Tx) {
        use aiden_browser::link_opener::LinkOpenerEffect;
        match effect {
            LinkOpenerEffect::OpenExternal { url } => {
                if let Err(e) = crate::links::open_external(self, &url) {
                    self.toast_error_now("The link could not be opened.", Some(&e));
                }
            }
            LinkOpenerEffect::OpenInBrowser { workspace_id, url, chat_id } => {
                // The page opens beside the chat, where the full view of a PDF would cover it.
                self.transcript_ui.expanded_image = None;
                if let Err(reason) = self.open_link_in_browser(&workspace_id, &url, chat_id.as_deref(), tx) {
                    let fallbacks =
                        aiden_browser::link_opener::LinkOpenerState::on_open_in_browser_failed(&url, Some(&reason));
                    for fb in fallbacks {
                        self.link_opener_effect(fb, tx);
                    }
                }
            }
            LinkOpenerEffect::PreviewFile { workspace_id, path, chat_id } => {
                // TS `previewFile` → `browserApi.command(target, { action: "open_file", path })`: a
                // direct user open discovers static local dependencies (`prepareUserPreview`),
                // reserves the private loopback origin, opens a new shown tab on it, hands the lease
                // to that tab and releases the reservation; any failure is the renderer's toast.
                if let Err(e) = self.preview_workspace_file(&workspace_id, &path, chat_id.as_deref(), tx) {
                    self.toast_error_now(&e, None);
                }
            }
            LinkOpenerEffect::OpenInFiles { workspace_path } => {
                self.open_environment_tab(crate::environment_ui::EnvironmentTab::Files, tx);
                if !workspace_path.is_empty() {
                    self.reveal_workspace_path(&workspace_path, tx);
                }
            }
            LinkOpenerEffect::OpenFileExternal { workspace_id, workspace_path } => {
                // `browser:open-file-external`: only a workspace HTML/PDF file, resolved through
                // symlinks inside the workspace (`resolveExternalWorkspaceDocument`), reaches the
                // system's default app; any refusal is the renderer's "Couldn't open this file." toast.
                let folder = self
                    .workspaces
                    .iter()
                    .find(|w| w.id == workspace_id && !w.no_workspace)
                    .and_then(|w| w.folder_path.clone())
                    .filter(|p| !p.is_empty() && self.workspace_permission_for(&workspace_id) != "none");
                let result = match folder {
                    None => Err("Workspace file access is not available.".to_owned()),
                    Some(folder) => aiden_browser::external_document::resolve_external_workspace_document(
                        std::path::Path::new(&folder),
                        &workspace_path,
                    )
                    .and_then(|real| self.env.opener.open(aiden_core::OpenRequest::Path(real))),
                };
                if let Err(error) = result {
                    self.toast_error_now(&error, None);
                }
            }
            LinkOpenerEffect::SavePreference { preference } => {
                self.choose_link_opening(preference);
            }
            LinkOpenerEffect::CopyText { text, success_toast } => {
                tx.copy(text);
                self.toast_now(aiden_ui::toast::ToastKind::Success, &success_toast, None);
            }
            LinkOpenerEffect::ToastError(msg) => {
                self.toast_error_now(&msg, None);
            }
            LinkOpenerEffect::ToastMessage(msg) => {
                self.toast_now(aiden_ui::toast::ToastKind::Info, &msg, None);
            }
        }
    }
    fn quote_selection(&mut self, quote: TextQuoteInput, tx: &mut Tx) {
        // The shown transcript is the open chat's, so its message box takes the quote.
        let owner = crate::remote_chat::background::draft_owner(self);
        chips::add_quote(self, chips::Recipient::Chat(&owner), quote, tx);
    }
    fn copy_quoted_text(&mut self, text: &str, tx: &mut Tx) {
        tx.copy_then(text, |app: &mut App, copied, _: &mut Tx| {
            if copied.is_err() {
                app.toast_now(aiden_ui::toast::ToastKind::Error, "Couldn't copy quoted text.", None);
            }
        });
    }
    /// `useProviderFailureAction`: Open Providers opens Settings; Try again and Continue send
    /// their visible follow-up turn; Compact runs a manual compaction that holds the queue.
    fn provider_failure_action(&mut self, _message_id: &str, action: ProviderFailureAction, _tx: &mut Tx) {
        if crate::remote_chat::provider_failure_action(self, action) {
            return;
        }
        match action {
            ProviderFailureAction::OpenProviders => {
                self.go_to(Route::Settings { section: Some("providers".to_owned()) });
            }
            ProviderFailureAction::TryAgain | ProviderFailureAction::Continue => {
                let Some(follow_up) = action.follow_up() else { return };
                if let Some(actions) = self.transcript.failure_actions.as_mut() {
                    actions.busy = true;
                    self.bump_transcript_find_rev();
                }
                if let Err(error) = self.send_message(follow_up) {
                    if let Some(actions) = self.transcript.failure_actions.as_mut() {
                        actions.busy = false;
                        self.bump_transcript_find_rev();
                    }
                    self.toast_error_now(&error, None);
                }
            }
            ProviderFailureAction::Compact => {
                let chat_id = self.composer_chat_id();
                if let Some(actions) = self.transcript.failure_actions.as_mut() {
                    actions.busy = true;
                    self.bump_transcript_find_rev();
                }
                if let Err(error) = self.compact_chat(&chat_id, None) {
                    if let Some(actions) = self.transcript.failure_actions.as_mut() {
                        actions.busy = false;
                        self.bump_transcript_find_rev();
                    }
                    self.toast_error_now(&error, None);
                }
            }
        }
    }
    fn switch_model(&mut self, tx: &mut Tx) {
        if crate::remote_chat::switch_model(self) {
            return;
        }
        aiden_feature_models::popover::open_model_popover(self, tx);
    }

    fn read_aloud_play(&mut self, message_id: &str, _tx: &mut Tx) {
        crate::tts::handle_play(self, message_id);
    }

    fn read_aloud_pause(&mut self, _tx: &mut Tx) {
        crate::tts::handle_pause(self);
    }

    fn read_aloud_resume(&mut self, _tx: &mut Tx) {
        crate::tts::handle_resume(self);
    }

    fn read_aloud_stop(&mut self, _tx: &mut Tx) {
        crate::tts::handle_stop(self);
    }
    fn retry_usage_limit(&mut self, _tx: &mut Tx) {
        let Some(chat_id) = self.open_chat_id().map(str::to_owned) else { return };
        let owner = aiden_generation_core::contracts::UsageOwner::Chat(chat_id);
        self.services.limits.retry_now_for(&owner);
    }
    fn open_subagent(&mut self, run_id: &str, tx: &mut Tx) {
        // Closing the panel puts focus back on the chip.
        let chip = aiden_feature_transcript::subagent_chips::subagent_chip_key(run_id);
        self.open_subagents_panel(Some(run_id), Some(chip), tx);
    }
    fn follow_up_subagent(&mut self, run_id: &str, label: &str, tx: &mut Tx) {
        self.follow_up_with_subagent(run_id, label, tx);
    }
    fn subagent_follow_up_enabled(&self) -> bool {
        self.subagents_enabled()
    }
    /// `subagentsApi.get(chatId, runId)`: the chat's recorded snapshot for `run_id`.
    fn read_subagent_findings(&mut self, run_id: &str) -> Option<aiden_subagents::wire::SubagentRunSnapshot> {
        let chat_id = self.open_chat_id()?;
        self.subagents_ui
            .live_for_chat(chat_id)
            .iter()
            .find(|s| aiden_transcript_core::subagent_view::snapshot_fields(s).run_id == run_id)
            .cloned()
    }
    /// `handleVisualPrompt`: while a reply runs the follow-up lands in the composer draft
    /// (`stageComposerText`); otherwise it sends as a message, and a failed send stages it. The
    /// text is a visual's or an app's, so it never runs one of Aiden's commands on either path.
    fn send_visual_prompt(&mut self, text: &str, _tx: &mut Tx) {
        let stage = |app: &mut App| {
            crate::turns::queue::deliver_draft(
                app,
                aiden_composer_core::draft_store::DraftDelivery::Staged {
                    text: aiden_slash::core::quote_leading_command(text).into_owned(),
                    options: aiden_composer_core::draft_store::StageOptions::default(),
                },
            );
        };
        if self.transcript.visual_follow_up_busy {
            stage(self);
            return;
        }
        if let Err(error) = self.send_message(text) {
            stage(self);
            self.toast_error_now(&error, None);
        }
    }
    /// `chats:exportHtmlArtifact` (`exportStoredHtmlArtifact`): the save dialog (`Export artifact`,
    /// `<title>.html`, HTML filter), then the standalone document with the vendored host libraries,
    /// written owner-only. A cancelled dialog does nothing.
    /// NOTE O-browser7b: `chatsApi.htmlArtifactSrcdoc` -> `wrapStoredHtmlArtifact`.
    fn html_artifact_preview(
        &mut self,
        chat_id: &str,
        media_id: &str,
        theme: &serde_json::Value,
    ) -> Option<Result<Option<aiden_feature_transcript::host::HtmlArtifactPreview>, String>> {
        Some(crate::html_guests::artifact_preview(self, chat_id, media_id, theme))
    }
    fn remember_html_artifact_height(&mut self, chat_id: &str, media_id: &str, height: u32) {
        drop(self.services.extensions.generative_ui_artifacts().remember_height(chat_id, media_id, height));
    }
    fn post_to_html_guest(&mut self, media_id: &str, message: serde_json::Value) {
        crate::html_guests::post(self, media_id, &message);
    }
    fn html_guest_surface(&self, frame: &aiden_feature_transcript::html_frame::HtmlGuestFrame) -> Option<rune::El> {
        crate::html_guests::surface_view(self, frame)
    }
    fn mcp_app_request(&mut self, chat_id: &str, request: aiden_feature_transcript::mcp_app_frame::McpAppRequest) {
        crate::mcp_apps::request(self, chat_id, request);
    }
    /// `mcpAppPrompt` in the chat, `handleAppMessage` in a Bot's: the confirmed message goes to the
    /// conversation whose app asked, or nowhere once the person has left it.
    fn send_mcp_app_message(&mut self, chat_id: &str, text: &str, tx: &mut Tx) {
        if let Some(bot_id) = crate::bots::chat_sync::open_chat(self) {
            if chat_id == aiden_shared::mcp_apps::mcp_app_bot_chat_id(&bot_id) {
                let send = self.bots_ui.chat_pane.send_app_message(text);
                crate::bots::ui::run_effects(self, vec![send]);
                self.sync();
            }
        } else if chat_id == self.transcript.chat_id {
            self.send_visual_prompt(text, tx);
        }
    }
    fn export_html_visual(&mut self, media_id: &str, _title: &str, tx: &mut Tx) {
        let chat_id = self.transcript.chat_id.clone();
        let store = std::sync::Arc::clone(self.services.extensions.generative_ui_artifacts());
        let artifact = match store.artifact_for(&chat_id, media_id) {
            Ok(Some(artifact)) => artifact,
            Ok(None) => {
                self.toast_error_now(
                    "Could not export this visualization. That artifact is no longer available.",
                    None,
                );
                return;
            }
            Err(error) => {
                self.toast_error_now(&format!("Could not export this visualization. {error}"), None);
                return;
            }
        };
        let safe: String = {
            let mut out = String::new();
            let mut dash = false;
            for c in artifact.title.chars() {
                if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-' {
                    out.push(c);
                    dash = false;
                } else if !dash {
                    out.push('-');
                    dash = true;
                }
            }
            if out.is_empty() { "artifact".to_owned() } else { out }
        };
        let options = rune::FileDialogOptions {
            title: "Export artifact".to_owned(),
            file_name: Some(format!("{safe}.html")),
            filters: vec![("HTML".to_owned(), vec!["html".to_owned()])],
            ..rune::FileDialogOptions::default()
        };
        let media_id = media_id.to_owned();
        tx.save_file(options, move |s: &mut App, result, _tx: &mut Tx| {
            let path = match result {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(error) => {
                    s.toast_error_now(&format!("Could not export this visualization. {error}"), None);
                    return;
                }
            };
            let written = (|| -> Result<(), String> {
                let html = store
                    .html_for(&chat_id, &media_id)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "That artifact is no longer available.".to_owned())?;
                let libraries = aiden_genui_core::host_libraries::load_generative_ui_host_libraries_in(
                    &aiden_genui_core::host_libraries::generative_ui_library_directory(),
                )?;
                let document =
                    aiden_genui_core::html::generative_ui_export_document(&html, &artifact.title, &libraries, None)?;
                use std::io::Write as _;
                use std::os::unix::fs::OpenOptionsExt as _;
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&path)
                    .map_err(|e| e.to_string())?;
                file.write_all(document.as_bytes()).map_err(|e| e.to_string())
            })();
            if let Err(error) = written {
                s.toast_error_now(&format!("Could not export this visualization. {error}"), None);
            }
        });
    }
    fn save_ui_visual_state(
        &mut self,
        message_id: &str,
        visual_id: &str,
        state: &std::collections::BTreeMap<String, serde_json::Value>,
        _tx: &mut Tx,
    ) {
        let chat_id = self.transcript.chat_id.clone();
        if chat_id.is_empty() {
            return;
        }
        if let Ok(json_str) = serde_json::to_string(state)
            && let Ok(val) = aiden_json::parse(&json_str)
            && let Err(error) = self.services.chats.update_ui_visual_state(&chat_id, message_id, visual_id, &val)
        {
            eprintln!("aiden: could not save a visual's state: {error}");
        }
    }
    fn artifact_ui_action(
        &mut self,
        _visual_id: &str,
        action: aiden_feature_transcript::visuals::AidenUiEvaluatedAction,
        tx: &mut Tx,
    ) {
        crate::artifacts_ui::on_artifact_ui_action(self, action, tx);
    }
    fn keep_ui_visual(&mut self, chat_id: &str, message_id: &str, visual_id: &str, tx: &mut Tx) -> Result<(), String> {
        let res = self.services.artifacts.keep_visual_sync(chat_id, message_id, visual_id);
        if res.is_ok() {
            crate::artifacts_ui::sync_artifacts(self);
            self.open_environment_tab(crate::environment_ui::EnvironmentTab::Artifacts, tx);
        }
        res
    }
    fn place_design_artifact(
        &mut self,
        chat_id: &str,
        media_id: &str,
        view_size: Option<aiden_feature_transcript::host::DesignCanvasViewSize>,
        tx: &mut Tx,
    ) -> Result<aiden_feature_transcript::host::PlaceDesignArtifactResult, String> {
        use aiden_feature_transcript::host::{PlaceDesignArtifactError, PlaceDesignArtifactResult};
        let reply = self.services.design.place_artifact(
            crate::app::DOCUMENT_ID,
            chat_id,
            media_id,
            view_size.map(|vs| (vs.w, vs.h)),
        )?;
        let _ = self.design_pane.poll_events(Some(tx));
        if let Some(status) = reply.get("status").and_then(serde_json::Value::as_str) {
            let frame_id = reply.get("frameId").and_then(serde_json::Value::as_str).unwrap_or("").to_owned();
            if status == "placed" {
                return Ok(PlaceDesignArtifactResult::Placed { frame_id });
            }
            if status == "already" {
                let page = reply.get("page").and_then(serde_json::Value::as_str).map(str::to_owned);
                return Ok(PlaceDesignArtifactResult::Already { frame_id, page });
            }
        }
        match reply.get("error").and_then(serde_json::Value::as_str) {
            Some("missing") => Ok(PlaceDesignArtifactResult::Error(PlaceDesignArtifactError::Missing)),
            Some("unsafe") => Ok(PlaceDesignArtifactResult::Error(PlaceDesignArtifactError::Unsafe)),
            Some("full") => Ok(PlaceDesignArtifactResult::Error(PlaceDesignArtifactError::Full)),
            Some(other) => Err(other.to_owned()),
            None => Err(aiden_feature_transcript::visuals::SEND_TO_CANVAS_FAILED.to_owned()),
        }
    }
    fn set_design_mode(
        &mut self,
        chat_id: &str,
        enabled: bool,
        source: aiden_feature_transcript::host::DesignModeSource,
        _tx: &mut Tx,
    ) {
        let mapped = match source {
            aiden_feature_transcript::host::DesignModeSource::Toggle => {
                aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Toggle
            }
            aiden_feature_transcript::host::DesignModeSource::Shortcut => {
                aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Shortcut
            }
            aiden_feature_transcript::host::DesignModeSource::Slash => {
                aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Slash
            }
            aiden_feature_transcript::host::DesignModeSource::Card => {
                aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Card
            }
        };
        self.set_chat_design_mode(chat_id, enabled, mapped);
    }
    fn open_review_focus(&mut self, focus_path: Option<&str>, highlight_paths: &[String], tx: &mut Tx) {
        self.git_review_focus(focus_path, highlight_paths, tx);
    }
    fn open_turn_diff(&mut self, turn_id: &str, tx: &mut Tx) {
        self.git_review_turn(turn_id, tx);
    }
    fn rollback_turn(&mut self, turn_id: &str, _tx: &mut Tx) {
        self.rollback_turn_of_open_chat(turn_id, TurnPlace::Reply);
    }
    fn copy_reverse_patch(&mut self, turn_id: &str, _tx: &mut Tx) {
        self.copy_reverse_patch_of_open_chat(turn_id, TurnPlace::Reply);
    }
    fn open_artifacts(&mut self, tx: &mut Tx) {
        self.open_environment_tab(crate::environment_ui::EnvironmentTab::Artifacts, tx);
    }
}

impl TranscriptClock for App {
    fn now_ms(&self) -> f64 {
        self.now() as f64
    }
}

impl TranscriptHost for App {
    fn transcript_ui(&self) -> &TranscriptUi {
        &self.transcript_ui
    }
    fn subagent_group_visibility_changed(&mut self, group_key: &str, slot_id: &str, on: bool) {
        if !on {
            // What ended while its card was on screen has been seen, also when no event came since (the
            // tray was closed over it, or the saved reply says it ended).
            self.sync_subagents_pill_for_open_chat();
        }
        self.transcript_ui.set_subagent_group_on_screen(group_key, slot_id, on);
        // A settled batch whose card is back on screen has been seen (`chat-pane.tsx`).
        self.sync_subagents_pill_for_open_chat();
    }
    /// NOTE R-browser / O-browser7b: guest HTML visuals draw in an offline browser engine tab
    /// (`crate::html_guests`); when the engine cannot run here the frame shows React's preview
    /// error (`Could not load this visualization.` + cause) instead of an endless loading well.
    fn html_visual_unavailable(&self) -> Option<String> {
        let error = match self.services.browser.engine().availability() {
            Err(error) => error.to_string(),
            Ok(()) => self.html_guests.error()?.to_owned(),
        };
        Some(format!("Could not load this visualization. {error}"))
    }
    /// NOTE O-browser6: the agent's browser recording under its activity line.
    fn browser_recording_view(&self, key: &str, recording: &aiden_protocol::Value) -> Option<rune::El> {
        crate::browser_recording_ui::card_view(self, key, recording)
    }
    fn activity_file_actions(&self) -> aiden_ui::components::file_actions::FileActionsOffer {
        self.offered_activity_file_actions()
    }
    fn transcript_ui_mut(&mut self) -> &mut TranscriptUi {
        &mut self.transcript_ui
    }
    fn chat_view_style(&self) -> aiden_theme::ChatViewStyle {
        self.applied.config.chat_view_style
    }
    fn reduced_motion(&self) -> bool {
        self.applied.reduce_motion
    }
    /// NOTE O-peers8: another computer's chat offers no Copy or Save on its images
    /// (`RemoteChatPane` passes no `imageActions`); they still Expand.
    fn image_actions_offered(&self) -> bool {
        crate::remote_chat::transcript(self).is_none()
    }
    fn attachment_image(&self, attachment: &aiden_protocol::Attachment) -> aiden_feature_transcript::AttachmentImage {
        if let Some(image) = crate::remote_chat::attachment_image(self, attachment) {
            return image;
        }
        let Some(image) = crate::turns::queue::attachment_thumbnail(self, attachment) else {
            return aiden_feature_transcript::AttachmentImage::Failed;
        };
        self.shell_cores.picture(image)
    }
    fn document_opens(&self, attachment: &aiden_protocol::Attachment) -> bool {
        crate::html_guests::document_opens(self, attachment)
    }
    fn document_surface(&self, attachment: &aiden_protocol::Attachment) -> Option<El> {
        Some(crate::html_guests::document_surface(self, attachment))
    }
    /// The card docks above the composer (`ScrollAreaFooterStack`), never in the scrolled
    /// transcript as well: see the composer's `ApprovalCard` slot.
    fn approval_slot(&self) -> Option<El> {
        None
    }
    /// The open Bot's conversation, or else the open chat. A chat on another Mac has no apps here.
    fn mcp_app_chats(&self) -> Vec<McpAppChat> {
        if let Some(bot_id) = crate::bots::chat_sync::open_chat(self) {
            let calls = self.bots_ui.chat_pane.transcript_rows().into_iter().flat_map(|row| match row {
                BotTranscriptRow::McpApps { calls, .. } => calls,
                _ => Vec::new(),
            });
            return vec![McpAppChat {
                chat_id: aiden_shared::mcp_apps::mcp_app_bot_chat_id(&bot_id),
                accepts_messages: true,
                follow_up_busy: false,
                calls: Some(McpAppCalls::Bot(calls.collect())),
            }];
        }
        if self.open_chat_id() != Some(self.transcript.chat_id.as_str()) || crate::remote_chat::active(self) {
            return Vec::new();
        }
        vec![McpAppChat {
            chat_id: self.transcript.chat_id.clone(),
            accepts_messages: true,
            follow_up_busy: self.transcript.visual_follow_up_busy,
            calls: None,
        }]
    }
    fn mcp_app_environment(&self) -> McpAppEnvironment {
        use aiden_extensions::generative_ui::GenerativeUiInlineVisuals;
        McpAppEnvironment {
            host_version: self.env.version.clone(),
            locale: crate::dock_badge::detect_system_locale(&self.env.env_snapshot),
            time_zone: Some(aiden_schedule::system_timezone()),
            auto_open: crate::turns::visual_snapshots::inline_visuals_mode(&self.services.stores)
                != Some(GenerativeUiInlineVisuals::Off),
        }
    }
    /// The chat is one pane beside the sidebar: `view::root` draws these over the window.
    fn draws_window_dialogs(&self) -> bool {
        true
    }
    fn markdown_theme(&self) -> MarkdownTheme {
        MarkdownTheme::new(&self.applied, self.applied.reduce_motion)
    }
    fn chat_max_width(&self) -> Option<f32> {
        self.chat_column_max_width()
    }
    /// The stacked design layout covers the conversation with the canvas (`bodyHidden`).
    fn body_replacement_slot(&self) -> Option<El> {
        self.design_canvas_covers_chat().then(rune::el)
    }
    fn chrome_insets(&self) -> aiden_feature_transcript::ChromeInsets {
        aiden_feature_transcript::ChromeInsets {
            scrollbar_gutter: aiden_ui::components::shell::SCROLLBAR_GUTTER,
            ..aiden_feature_transcript::ChromeInsets::default()
        }
    }
    /// Quick View floats over the right edge of the conversation (`DismissHoverSurfaces
    /// when={floating}`): entering closes the transcript's open hover cards once.
    fn floating_panel_open(&self) -> bool {
        let width = self.environment_container_width();
        self.environment_ui.quick_view_visible(width)
    }
    fn message_cards(&self, message: &aiden_protocol::ChatMessage) -> Vec<El> {
        let mut cards = crate::app_controls::message_cards(self, message);
        cards.extend(crate::app_proposals::message_cards(self, message));
        cards
    }
    fn fork_summary_slot(&self, after_message_id: &str) -> Option<El> {
        if let Some(slot) = crate::remote_chat::fork_summary_slot(self, after_message_id) {
            return slot;
        }
        crate::chat_copy_export::fork_summary_slot(self, after_message_id)
    }
    fn fork_summary_fingerprint(&self) -> Option<u64> {
        Some(
            crate::remote_chat::fork_summary_fingerprint(self)
                .unwrap_or_else(|| crate::chat_copy_export::fork_summary_fingerprint(self)),
        )
    }
    fn empty_state_slot(&self) -> Option<El> {
        if let Some(slot) = crate::remote_chat::empty_state(self) {
            return slot;
        }
        crate::view::chat_empty_state(self)
    }
    fn empty_state_fingerprint(&self) -> Option<u64> {
        Some(
            crate::remote_chat::empty_state_fingerprint(self)
                .unwrap_or_else(|| crate::view::chat_empty_state_fingerprint(self)),
        )
    }
    fn svg_drawer(&self) -> std::rc::Rc<dyn Fn(&str) -> aiden_markdown::SvgDrawing> {
        let cores = &self.shell_cores;
        drawn_svg(&cores.image_cache, &cores.svg_previews, &cores.decoding)
    }
}

/// Draws the SVG blocks of a reply. `previews` keeps the ones drawn, and a drawing still being
/// made waits in `decoding`.
pub(crate) fn drawn_svg(
    cache: &std::sync::Arc<rune::ImageCache>,
    previews: &std::rc::Rc<std::cell::RefCell<std::collections::HashMap<String, rune::Image>>>,
    decoding: &std::rc::Rc<std::cell::RefCell<Vec<rune::Image>>>,
) -> std::rc::Rc<dyn Fn(&str) -> aiden_markdown::SvgDrawing> {
    let cache = std::sync::Arc::clone(cache);
    let previews = std::rc::Rc::clone(previews);
    let decoding = std::rc::Rc::clone(decoding);
    std::rc::Rc::new(move |svg: &str| {
        let image = {
            let mut map = previews.borrow_mut();
            if let Some(existing) = map.get(svg) {
                existing.clone()
            } else {
                if map.len() >= 64 {
                    map.clear();
                }
                let img = cache.svg(svg.as_bytes().to_vec(), 512.0, 2.0);
                map.insert(svg.to_owned(), img.clone());
                img
            }
        };
        if !image.is_ready() {
            decoding.borrow_mut().push(image);
            aiden_markdown::SvgDrawing::Pending
        } else if image.error().is_some() {
            aiden_markdown::SvgDrawing::Failed
        } else {
            aiden_markdown::SvgDrawing::Ready(image)
        }
    })
}

/// The picture of an image attachment, from its own bytes or from the chat it is saved in.
pub(crate) fn stored_attachment_image(
    chats: &aiden_chats::ChatStore,
    cache: &rune::ImageCache,
    attachment: &aiden_protocol::Attachment,
) -> Option<rune::Image> {
    if let Some(data) = attachment.data.as_deref() {
        use base64::Engine as _;
        return base64::engine::general_purpose::STANDARD.decode(data).ok().map(|bytes| cache.load(bytes));
    }
    let url = attachment.url.as_deref().filter(|url| url.starts_with("aiden-attachment:"))?;
    let answer = aiden_chats::renderer::handle_chat_attachment_request(
        chats,
        &aiden_chats::renderer::AttachmentRequest {
            method: "GET".to_owned(),
            url: url.to_owned(),
            if_none_match: None,
        },
    );
    (answer.status == 200 && !answer.body.is_empty()).then(|| cache.load(answer.body))
}

/// The Settings choice for work details as the transcript reads it.
pub(crate) fn work_details_mode(
    choice: aiden_theme::WorkDetails,
) -> aiden_transcript_core::work_details::WorkDetailsMode {
    use aiden_transcript_core::work_details::WorkDetailsMode as Mode;
    match choice {
        aiden_theme::WorkDetails::Compact => Mode::Compact,
        aiden_theme::WorkDetails::Standard => Mode::Standard,
        aiden_theme::WorkDetails::Detailed => Mode::Detailed,
        aiden_theme::WorkDetails::Verbose => Mode::Verbose,
    }
}

/// `ambientProfiles`' value: the inputs the ambient options were built from, so any change (a
/// model, folder, permission or connector set) misses instead of showing a stale meter.
#[derive(Debug, Clone)]
pub struct AmbientContextProfile {
    /// Everything the options depend on.
    pub key: String,
    /// The ambient options without the process-built MCP tools, which are attached per read.
    pub options: aiden_chat_orchestration::generation::GenerationContextOptions,
}

/// `RECENT_CHAT_PROFILE_LIMIT` (`context-pressure.ts`).
pub const RECENT_CHAT_PROFILE_LIMIT: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(16) {
    Some(limit) => limit,
    None => panic!("the limit is not zero"),
};

fn permission_key(permission: Option<aiden_chat_orchestration::prompt::ChatSystemPromptPermission>) -> &'static str {
    use aiden_chat_orchestration::prompt::ChatSystemPromptPermission;
    match permission {
        Some(ChatSystemPromptPermission::Ask) => "ask",
        Some(ChatSystemPromptPermission::Full) => "full",
        _ => "none",
    }
}

/// The journal's messages, how much there is to walk in them, and the visible ones after them.
type HistoryToCount<'a> = (Arc<Vec<aiden_agent_core::AgentMessage>>, usize, &'a [ChatMessage]);

impl App {
    /// Projects the composer's context-usage meter snapshot for `chat_id` (`None` on a draft
    /// chat, with no usable selected model, or while hidden in Appearance).
    /// Projects context pressure for the Environment Context inspector regardless of whether the
    /// composer's compact context meter is hidden (`show_composer_context_usage`).
    pub(crate) fn project_context_for_inspector(
        &self,
    ) -> Option<aiden_composer_core::context_pressure::ChatContextPressure> {
        let chat_id = self.open_chat_id()?;
        self.project_chat_context_inner(chat_id, self.now(), true)
    }

    /// The open chat's reading without the composer draft, which a compaction cannot shrink
    /// (`contextHistoryPressure`), whether or not the meter is shown.
    pub(crate) fn project_chat_history_context(
        &self,
        chat_id: &str,
    ) -> Option<aiden_composer_core::context_pressure::ChatContextPressure> {
        self.project_chat_context_inner(chat_id, self.now(), false)
    }

    pub(crate) fn project_composer_context(
        &self,
        chat_id: &str,
        now_ms: i64,
    ) -> Option<aiden_composer_core::context_pressure::ChatContextPressure> {
        if !self.appearance.show_composer_context_usage {
            return None;
        }
        self.project_chat_context_inner(chat_id, now_ms, true)
    }

    /// The messages the next request starts from, and the visible ones that came after they were read.
    /// `None` while there is no journal to count: the visible messages stand in for it.
    fn journal_history(&self, chat_id: &str, supports_pdf: bool) -> Option<HistoryToCount<'_>> {
        let context = self.chat_journal_context(chat_id)?;
        let messages = Arc::clone(context.priced(supports_pdf));
        let visible = self.transcript.messages.as_slice();
        let read = context.through.as_deref().and_then(|id| visible.iter().rposition(|message| message.id == id));
        match read {
            Some(at) => Some((messages, context.weight, &visible[at + 1..])),
            // A go-back took the last message away: a running reply starts from what is shown, and
            // otherwise the journal is about to be read again.
            None if self.turns.live.contains_key(chat_id) => None,
            None => Some((messages, context.weight, &[])),
        }
    }

    fn project_chat_context_inner(
        &self,
        chat_id: &str,
        now_ms: i64,
        with_draft: bool,
    ) -> Option<aiden_composer_core::context_pressure::ChatContextPressure> {
        if self.open_chat_id() != Some(chat_id) {
            return None;
        }
        let meta = self.services.chats.get_meta(chat_id).ok().flatten();
        // The composer's own selection leads the saved pair (context-pressure.ts:298-303).
        let selection = self.chat_model_selection_for(chat_id);
        let provider_id = Some(selection.provider_id.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| meta.as_ref().and_then(|m| m.get("providerId")).and_then(aiden_json::Value::as_str))
            .filter(|s| !s.is_empty())?;
        let model_id = Some(selection.model.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| meta.as_ref().and_then(|m| m.get("model")).and_then(aiden_json::Value::as_str))
            .filter(|s| !s.is_empty())?;
        let (model, _) = self.services.providers.resolve_now(provider_id, model_id)?;
        if !model.context_window.is_finite() || model.context_window <= 0.0 {
            return None;
        }
        let workspace_id = meta
            .as_ref()
            .and_then(|m| m.get("workspaceId"))
            .and_then(aiden_json::Value::as_str)
            .or(self.composer_snap.active_workspace_id.as_deref());
        let workspace = workspace_id.and_then(|id| self.workspace_by_id(id));
        let settings_doc = self.services.stores.settings.load_shared().ok();
        let local_doc = self.services.stores.local.load_shared().ok();
        let ws_record = workspace_id.and_then(|id| {
            local_doc
                .as_ref()?
                .get("workspaces")?
                .as_array()?
                .iter()
                .find(|w| w.get("id").and_then(aiden_json::Value::as_str) == Some(id))
        });
        let no_workspace = workspace
            .map(|w| w.no_workspace)
            .or_else(|| ws_record.and_then(|w| w.get("noWorkspace")).and_then(aiden_json::Value::as_bool))
            .unwrap_or(false);
        let folder_path = workspace
            .and_then(|w| w.folder_path.as_deref())
            .or_else(|| ws_record.and_then(|w| w.get("folderPath")).and_then(aiden_json::Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let settings_inner = settings_doc.as_ref().and_then(|d| d.get("settings"));
        let global_mode = aiden_approvals::approval_mode::effective_approval_mode(settings_inner, true);
        let policy = aiden_approvals::approval_mode::workspace_approval_policy(ws_record, global_mode);
        let full = policy.mode == aiden_approvals::approval_mode::ApprovalMode::Never
            && policy.mac_grants.contains(&aiden_approvals::approval_mode::MacGrantClass::Shell)
            && policy.mac_grants.contains(&aiden_approvals::approval_mode::MacGrantClass::Files);
        let permission = Some(if folder_path.is_none() || policy.chat_only {
            aiden_chat_orchestration::prompt::ChatSystemPromptPermission::None
        } else if full {
            aiden_chat_orchestration::prompt::ChatSystemPromptPermission::Full
        } else {
            aiden_chat_orchestration::prompt::ChatSystemPromptPermission::Ask
        });
        // `ambientProfiles` (`RecentChatCache`): a meter poll reuses the options an unchanged chat
        // already built; a key change (model, folder, permission, connectors) rebuilds them.
        let mcp_server_ids = ambient_mcp_server_ids(&self.services.mcp.configured_servers(), ws_record);
        // A turn of a model whose Tool calling is off declares none.
        let tools_off = aiden_chat_orchestration::model_catalog::ModelCatalog::tool_calling_off(
            &self.services.providers,
            provider_id,
            model_id,
        );
        // The branch the window already knows; reading the meter starts no Git.
        let branch = self
            .workspace_folder
            .cached_branch
            .as_ref()
            .filter(|(id, _)| permission_key(permission) != "none" && workspace_id == Some(id.as_str()))
            .and_then(|(_, branch)| branch.clone());
        let key = format!(
            "{}:{}:{}:{}:{}:{}:{}:{tools_off}:{}",
            model.context_window,
            model.accepts_images(),
            model.accepts_pdfs(),
            workspace_id.unwrap_or_default(),
            folder_path.as_deref().unwrap_or_default(),
            permission_key(permission),
            mcp_server_ids.join(","),
            branch.as_deref().unwrap_or_default(),
        );
        let cached = {
            let mut cache = self.ambient_profiles.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.get(chat_id).filter(|profile| profile.key == key).map(|profile| profile.options.clone())
        };
        let mut options = cached.unwrap_or_else(|| {
            // `buildAgentTools(...)` (context-pressure.ts): the base tools a turn declares, whose
            // names the system prompt is built for.
            let permission_name = permission_key(permission);
            let mut base_tools = crate::turns::tools::ambient_base_tools(
                &self.services,
                &self.env,
                chat_id,
                workspace_id,
                folder_path.as_deref().map(std::path::Path::new),
                Some(permission_name),
            );
            if tools_off {
                base_tools.clear();
            }
            // The snapshot the `skill` tool above was built from.
            let skill_snapshot = crate::turns::skills::host_skills(&self.services, &self.env)
                .zip(workspace_id)
                .and_then(|(skills, id)| skills.prompt_snapshot(id, permission_name != "none", &[]));
            let base = aiden_chat_orchestration::prompt::build_workspace_chat_base_prompt(
                &aiden_chat_orchestration::prompt::WorkspaceChatBasePromptInput {
                    folder_path: folder_path.clone(),
                    branch: branch.clone(),
                    permission,
                    skill_snapshot,
                    tool_names: base_tools.iter().map(|tool| tool.name().to_owned()).collect(),
                    no_workspace,
                },
            );
            let built = aiden_chat_orchestration::generation::GenerationContextOptions {
                context_window: model.context_window,
                system_prompt: base.system_prompt,
                prompt_sections: base
                    .skills
                    .map(|text| (aiden_chat_orchestration::generation::ContextPromptSectionId::Skills, text))
                    .into_iter()
                    .collect(),
                tools: base_tools
                    .iter()
                    .map(|tool| aiden_chat_orchestration::generation::ContextTool::from_agent_tool(tool.as_ref()))
                    .collect(),
                provider_id: Some(provider_id.to_owned()),
                model_id: Some(model_id.to_owned()),
                supports_images: Some(model.accepts_images()),
                supports_pdf: model.accepts_pdfs(),
                retains_system_updates: aiden_chat_orchestration::generation::model_retains_system_updates(&model),
                ..aiden_chat_orchestration::generation::GenerationContextOptions::default()
            };
            if let Ok(mut cache) = self.ambient_profiles.lock() {
                cache.set(chat_id, AmbientContextProfile { key: key.clone(), options: built.clone() });
            }
            built
        });
        // `nextRequestContextOptions`: another model of the same size may have been picked since.
        options.provider_id = Some(provider_id.to_owned());
        options.model_id = Some(model_id.to_owned());
        options.retains_system_updates = aiden_chat_orchestration::generation::model_retains_system_updates(&model);
        // `withRuntimeTools` (context-pressure.ts): the MCP tools this process already built for
        // the chat's enabled, tool-offering servers, never connecting. Codemode turns (a workspace
        // chat with its folder and access) declare codemode + tool_search instead of deferred MCP
        // tools; other turns declare the MCP tools directly.
        let codemode = workspace_id.is_some()
            && folder_path.is_some()
            && ws_record.and_then(|w| w.get("permission")).and_then(aiden_json::Value::as_str) != Some("none");
        let extra = aiden_chat_orchestration::generation::ambient_runtime_tool_estimate_for(
            codemode,
            &self.services.mcp.peek_built_context_tools(&mcp_server_ids),
        );
        if !tools_off && !extra.is_empty() {
            let names: std::collections::HashSet<String> = options.tools.iter().map(|tool| tool.name.clone()).collect();
            options.tools.extend(extra.into_iter().filter(|tool| !names.contains(&tool.name)));
        }
        // `getCompactionSettings()` (context-pressure.ts): read per projection, outside the cached profile.
        options.compaction_reserve_tokens =
            crate::turns::context_lifecycle::turn_compaction_preferences(&self.services.stores)
                .input_reserve_tokens(&model);
        let streaming = if self.transcript.persisted_handoff_message_id.is_none() {
            self.transcript.streaming_text.as_deref().filter(|s| !s.is_empty())
        } else {
            None
        };
        let draft_files = if with_draft { self.composer.attachments.as_slice() } else { &[] };
        let draft_text = if with_draft { self.composer.edit.text.as_str() } else { "" };
        let draft = pressure::draft_key(draft_text, draft_files);
        let saved_source = self.active_opened_source(chat_id);
        let (journal, unread) = match self.journal_history(chat_id, options.supports_pdf) {
            Some((context, weight, unread)) => (Some((context, weight)), unread),
            None => (None, self.transcript.messages.as_slice()),
        };
        let request = pressure::NextRequest {
            chat_id,
            with_draft,
            journal,
            unread,
            streaming,
            draft_text,
            draft_files,
            draft: draft.as_deref(),
        };
        let long = self.long_history_pressure(&request, &options, now_ms as f64);
        let journal = request.journal.as_ref().map(|(context, _)| context);
        let pressure = if let Some(long) = long {
            long?
        } else if let Some(saved) = saved_source.as_ref()
            && let Some(hit) = self.priced_context_fast(
                saved,
                streaming,
                draft.as_deref(),
                journal.map(Arc::downgrade).as_ref(),
                &options,
                now_ms as f64,
            )
        {
            hit
        } else {
            let messages = request.parts(&options).messages(&options, now_ms as f64);
            let fast_key = saved_source.map(|saved| pressure::FastPricedKey {
                saved,
                streaming: streaming.map(str::to_owned),
                draft,
                journal: journal.map(Arc::downgrade),
            });
            self.priced_context_with_key(messages, options, now_ms as f64, fast_key)
        };
        let mut reading = to_composer_pressure(pressure);
        reading.prompt_cache = self.chat_prompt_cache_window(chat_id, &model);
        reading.last_cache_miss = Self::chat_last_cache_miss(chat_id);
        Some(reading)
    }
}

/// Enabled, tool-offering servers the workspace may use (`withoutWorkspaceDisabledMcpServers`
/// + `server.enabled && mcpServerOffersTools(server)`).
fn ambient_mcp_server_ids(
    servers: &[aiden_mcp::server::McpServer],
    ws_record: Option<&aiden_json::Value>,
) -> Vec<String> {
    let workspace_id = ws_record.and_then(|ws| ws.get("id")).and_then(aiden_json::Value::as_str);
    let workspace =
        aiden_mcp::assistant::McpWorkspace::of_record(workspace_id, ws_record.and_then(aiden_json::Value::as_object));
    aiden_mcp::assistant::without_workspace_disabled_mcp_servers(servers.to_vec(), Some(&workspace))
        .into_iter()
        .filter(|server| server.enabled && aiden_mcp::exposure::mcp_server_offers_tools(Some(server.exposure)))
        .map(|server| server.id)
        .collect()
}

fn to_composer_pressure(
    p: aiden_chat_orchestration::generation::ChatContextPressure,
) -> aiden_composer_core::context_pressure::ChatContextPressure {
    use aiden_composer_core::context_pressure::{
        ChatContextPressure, ContextBreakdown, ContextBreakdownCategory, ContextPressureSource,
        DeferredContextCategory, DeferredContextServer,
    };
    let source = if p.source == "provider-anchored" {
        ContextPressureSource::ProviderAnchored
    } else {
        ContextPressureSource::Estimated
    };
    let breakdown = p.breakdown.map(|b| ContextBreakdown {
        categories: b
            .categories
            .into_iter()
            .map(|c| ContextBreakdownCategory { id: c.id, tokens: c.tokens as f64 })
            .collect(),
        deferred: b
            .deferred
            .into_iter()
            .map(|d| DeferredContextCategory {
                id: d.id,
                tokens: d.tokens as f64,
                count: d.count as f64,
                servers: d
                    .servers
                    .into_iter()
                    .map(|s| DeferredContextServer { name: s.name, count: s.count as f64, tokens: s.tokens as f64 })
                    .collect(),
            })
            .collect(),
    });
    ChatContextPressure {
        context_tokens: p.context_tokens,
        context_window: p.context_window,
        input_budget_tokens: p.input_budget_tokens,
        reserved_tokens: p.reserved_tokens,
        percent_of_window: p.percent_of_window,
        percent_of_usable_input: p.percent_of_usable_input,
        should_compact: p.should_compact,
        compacted: p.compacted,
        message_tokens: p.message_tokens,
        static_tokens: p.static_tokens,
        provider_usage_tokens: p.provider_usage_tokens,
        added_after_usage_anchor_tokens: p.added_after_usage_anchor_tokens,
        compressible_history_messages: p.compressible_history_messages as f64,
        source,
        computed_at: p.computed_at,
        breakdown,
        prompt_cache: None,
        last_cache_miss: None,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use super::*;
    use crate::launch::{bootstrap, launch_env, test_profile};
    use aiden_chats::NewChat;
    use aiden_core::{EnvSnapshot, Platform};
    use aiden_json::{Value, json};
    use aiden_shell_core::route::Route;

    fn test_app(root: &std::path::Path) -> App {
        let paths = test_profile(root);
        std::fs::create_dir_all(paths.user_data.join("chats")).expect("chats dir");
        bootstrap(&paths).expect("bootstrap profile");
        let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
        App::new(paths, env)
    }

    fn seed_provider(app: &mut App, model_id: &str, context_length: f64) {
        use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
        let mut model_metadata = std::collections::BTreeMap::new();
        model_metadata.insert(
            model_id.to_owned(),
            ProviderModelMetadata {
                source: "lmstudio".to_owned(),
                context_length: Some(context_length),
                ..ProviderModelMetadata::default()
            },
        );
        let provider = Provider {
            id: "lm-studio".to_owned(),
            kind: "openai".to_owned(),
            label: "LM Studio".to_owned(),
            base_url: "http://127.0.0.1:1234/v1".to_owned(),
            models: vec![model_id.to_owned()],
            model_metadata: Some(model_metadata),
            deployment: Some("local".to_owned()),
            ..Provider::default()
        };
        app.services.providers.set(vec![provider]);
        app.providers.selection.provider_id = "lm-studio".to_owned();
        app.providers.selection.model = model_id.to_owned();
    }

    /// Runs what the window was told to do until `done`.
    fn run_until(app: &mut App, done: impl Fn(&App) -> bool) {
        while !done(app) {
            let event = app.services.events.recv_timeout(std::time::Duration::from_secs(10)).expect("an answer");
            if let crate::app::UiEvent::App(crate::app::AppEvent::WindowTask(task)) = event {
                task.run(app);
            }
        }
    }

    /// main counts in its main process; here a key press in a chat with megabytes in it waited for the count.
    #[test]
    fn a_long_chat_is_counted_beside_the_window() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = test_app(dir.path());
        seed_provider(&mut app, "test-model", 32_768.0);
        let new = NewChat {
            title: Some("Long".to_owned()),
            workspace_id: Some("default".to_owned()),
            provider_id: Some("lm-studio".to_owned()),
            model: Some("test-model".to_owned()),
            ..NewChat::default()
        };
        let created = app.services.chats.create(new).expect("create chat");
        let chat_id = created.get("id").and_then(Value::as_str).expect("chat id").to_owned();
        let said = "A line of a very long log. ".repeat(80_000);
        let message = json!({ "id": "u_1", "role": "user", "content": said.as_str(), "createdAt": 1_000 });
        app.services.chats.append_message(&chat_id, &message, Default::default()).expect("save");
        app.navigate(Route::Chat { chat_id: chat_id.clone() });
        app.sync();
        assert!(
            app.composer_snap.context.is_none(),
            "the window waited for the count: {:?}",
            app.composer_snap.context
        );

        run_until(&mut app, |app| app.composer_snap.context.is_some());
        let first = app.composer_snap.context.clone().expect("a reading");
        assert!((first.message_tokens - said.len() as f64 / 4.0).abs() < 10.0, "{}", first.message_tokens);
        assert!(!app.context_reading_is_behind(&chat_id));

        // A key press draws the last reading; the next one counts the words too.
        app.composer.edit.text = "Forty more letters for the next request.".to_owned();
        app.sync();
        assert_eq!(app.composer_snap.context.as_ref().map(|now| now.message_tokens), Some(first.message_tokens));
        assert!(app.context_reading_is_behind(&chat_id), "nothing is compacted by the older reading");
        run_until(&mut app, |app| {
            app.composer_snap.context.as_ref().is_some_and(|now| now.message_tokens == first.message_tokens + 10.0)
        });
        assert!(!app.context_reading_is_behind(&chat_id));

        // Without the draft there is no answer until there is a right one.
        let history = |app: &App| app.project_chat_history_context(&chat_id).map(|now| now.message_tokens);
        assert_eq!(history(&app), None);
        run_until(&mut app, |app| history(app) == Some(first.message_tokens));
        app.services
            .chats
            .append_message(
                &chat_id,
                &json!({ "id": "a_1", "role": "assistant", "content": "Read it.", "createdAt": 2_000 }),
                Default::default(),
            )
            .expect("save");
        app.reload_transcript();
        assert_eq!(history(&app), None);
        run_until(&mut app, |app| history(app) == Some(first.message_tokens + 2.0));
    }

    #[test]
    fn project_composer_context_handles_draft_empty_no_workspace_zero_window_and_toggle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = test_app(dir.path());
        seed_provider(&mut app, "test-model", 32_768.0);
        app.sync();

        // Draft chat on Home hides the meter and keeps show_context_meter false.
        assert!(app.composer_snap.context.is_none());
        assert!(!app.composer_snap.show_context_meter);

        // Saved empty chat in the default noWorkspace folder projects static base prompt tokens.
        let created = app
            .services
            .chats
            .create(NewChat {
                title: Some("Empty no-workspace chat".to_owned()),
                workspace_id: Some("default".to_owned()),
                provider_id: Some("lm-studio".to_owned()),
                model: Some("test-model".to_owned()),
                ..NewChat::default()
            })
            .expect("create chat");
        let chat_id = created.get("id").and_then(Value::as_str).expect("chat id").to_owned();
        app.navigate(Route::Chat { chat_id: chat_id.clone() });
        app.sync();
        let empty = app.composer_snap.context.clone().expect("empty saved chat projects context");
        assert!(app.composer_snap.show_context_meter);
        assert!(empty.static_tokens > 0.0);
        assert_eq!(empty.context_window, 32_768.0);
        // `ambientContextOptions` counts `buildAgentTools(...)`: at least the scheduling tools.
        let builtin = empty
            .breakdown
            .as_ref()
            .and_then(|b| b.categories.iter().find(|c| c.id == "builtin-tools"))
            .map_or(0.0, |c| c.tokens);
        assert!(builtin > 0.0, "the estimate counts the base tool declarations: {:?}", empty.breakdown);

        // Persisted chat model fallback works when composer selection is temporarily empty.
        app.providers.selection.provider_id.clear();
        app.providers.selection.model.clear();
        let fallback = app.project_composer_context(&chat_id, 1_000).expect("falls back to chat meta model");
        assert_eq!(fallback.context_window, 32_768.0);
        app.providers.selection.provider_id = "lm-studio".to_owned();
        app.providers.selection.model = "test-model".to_owned();

        // Typing a non-empty draft increases projected message tokens.
        app.composer.edit.text = "A draft message that adds tokens to the next request.".to_owned();
        let with_draft = app.project_composer_context(&chat_id, 1_000).expect("projects draft text");
        assert!(with_draft.message_tokens > empty.message_tokens);

        // A reserve saved for this model moves the meter's budget at the next reading.
        let before = app.project_composer_context(&chat_id, 1_000).expect("projects the default reserve");
        let budget = json!({ "reserveTokens": 12_000, "keepRecentTokens": 1_000 });
        app.services
            .config
            .set_settings(&json!({ "compactionModelOverrides": { "lm-studio/test-model": budget } }))
            .expect("save the model budget");
        let after = app.project_composer_context(&chat_id, 1_000).expect("projects the saved reserve");
        assert!(
            after.reserved_tokens > before.reserved_tokens,
            "{} -> {}",
            before.reserved_tokens,
            after.reserved_tokens
        );
        assert!(after.input_budget_tokens < before.input_budget_tokens);

        // Turning off Show context usage in Appearance suppresses the projection.
        app.appearance.show_composer_context_usage = false;
        app.sync();
        assert!(app.composer_snap.context.is_none());
        assert!(!app.composer_snap.show_context_meter);
        app.appearance.show_composer_context_usage = true;

        // Unresolvable provider returns None cleanly and hides the meter.
        app.services.providers.set(Vec::new());
        app.sync();
        assert!(app.composer_snap.context.is_none());
        assert!(!app.composer_snap.show_context_meter);
    }

    /// rust-only: what `ambientContextOptions` (context-pressure.ts:200-262) puts into the prompt.
    #[test]
    fn the_meter_counts_skills_and_the_branch_and_no_tools_the_model_may_not_call() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = test_app(dir.path());
        seed_provider(&mut app, "test-model", 32_768.0);
        let folder = dir.path().join("project");
        std::fs::create_dir_all(folder.join(".aiden/skills/tidy")).expect("skill folder");
        let skill = format!("---\nname: tidy\ndescription: {}\n---\nTidy.\n", "Keeps the folder tidy. ".repeat(20));
        std::fs::write(folder.join(".aiden/skills/tidy/SKILL.md"), skill).expect("skill");
        let workspace = json!({ "id": "ws-meter", "name": "Meter", "folderPath": folder.to_string_lossy().as_ref(),
            "permission": "ask", "createdAt": 1.0, "updatedAt": 1.0 });
        app.services
            .stores
            .local
            .update(
                |doc| {
                    let workspaces = doc.as_object_mut().and_then(|root| root.get_mut("workspaces"));
                    if let Some(Value::Array(workspaces)) = workspaces {
                        workspaces.push(workspace.clone());
                    }
                    Ok(())
                },
                &|| true,
                None,
            )
            .expect("the workspace");
        let created = app
            .services
            .chats
            .create(NewChat { workspace_id: Some("ws-meter".to_owned()), ..NewChat::default() })
            .expect("create chat");
        let chat_id = created.get("id").and_then(Value::as_str).expect("chat id").to_owned();
        app.navigate(Route::Chat { chat_id: chat_id.clone() });
        app.sync();
        app.workspace_folder.cached_branch = None;
        let read = |app: &App| {
            let reading = app.project_composer_context(&chat_id, 1_000).expect("projects");
            let slices = reading.breakdown.expect("a breakdown").categories;
            let slice = move |id: &str| slices.iter().find(|c| c.id == id).map_or(0.0, |c| c.tokens);
            (reading.static_tokens, slice("skills"), slice("builtin-tools"))
        };
        let (without_branch, skills, tools) = read(&app);
        assert!(skills > 80.0, "the skill list counts: {skills}");
        assert!(tools > 0.0);

        app.workspace_folder.cached_branch =
            Some(("ws-meter".to_owned(), Some("feature/a-long-branch-name".to_owned())));
        assert!(read(&app).0 > without_branch, "the branch line counts");

        let mut providers = app.services.providers.all();
        for entry in providers.iter_mut().filter_map(|p| p.model_metadata.as_mut()).flat_map(|m| m.values_mut()) {
            entry.overrides = Some(json!({ "toolCall": false }));
        }
        app.services.providers.set(providers);
        assert_eq!(read(&app).2, 0.0, "a turn of this model declares no tools");
    }

    #[test]
    fn desktop_app_find_in_chat_uses_o1_revision_fast_path_and_rescans_on_transcript_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = test_app(dir.path());
        let chat = app.services.chats.create(NewChat::default()).expect("create chat");
        let chat_id = chat.get("id").and_then(Value::as_str).expect("chat id").to_owned();
        app.services
            .chats
            .append_message(
                &chat_id,
                &json!({ "role": "user", "content": "Find needle one here." }),
                aiden_chats::AppendMeta::default(),
            )
            .expect("append user");
        app.services
            .chats
            .append_message(
                &chat_id,
                &json!({ "role": "assistant", "content": "Another needle two reply." }),
                aiden_chats::AppendMeta::default(),
            )
            .expect("append assistant");
        app.navigate(Route::Chat { chat_id: chat_id.clone() });
        app.sync();
        assert_eq!(app.transcript.messages.len(), 2);

        let mut tx = rune::Tx::default();
        // Settle `TranscriptUi::open_chat` on the opened chat before opening Find (opening a new
        // chat intentionally closes any previous Find bar).
        aiden_feature_transcript::list::sync_with_tx(&mut app, Some(&mut tx));

        app.transcript_ui.find.open = true;
        app.transcript_ui.find.query.text = "needle".to_owned();

        // 1) Initial sync scans once using the O(1) revision path (0 full-transcript hashes).
        aiden_feature_transcript::list::sync_with_tx(&mut app, Some(&mut tx));
        assert_eq!(app.transcript_ui.find.full_fingerprint_count, 0, "production App must use O(1) revision path");
        assert_eq!(app.transcript_ui.find.scan_count, 1);
        assert_eq!(app.transcript_ui.find.total, 2);

        // 2) Repeated steady-state ticks (including idle `app.sync()`) must not bump rev or rescan.
        let steady_rev = app.transcript_find_rev;
        for _ in 0..5 {
            app.sync();
            aiden_feature_transcript::list::sync_with_tx(&mut app, Some(&mut tx));
        }
        assert_eq!(app.transcript_find_rev, steady_rev, "idle sync ticks must not bump transcript_find_rev");
        assert_eq!(app.transcript_ui.find.full_fingerprint_count, 0);
        assert_eq!(app.transcript_ui.find.scan_count, 1, "unchanged ticks must not rescan");

        // 3) Live streaming delta bumps rev and triggers exactly one rescan (still 0 full hashes).
        app.transcript_ui.find.last_refresh_ms = None;
        app.turns.live.insert(
            chat_id.clone(),
            crate::turns::LiveTurn {
                chat_id: chat_id.clone(),
                text: "Streaming needle three.\n\n".to_owned(),
                received: true,
                ..crate::turns::LiveTurn::default()
            },
        );
        app.sync();
        assert_ne!(app.transcript_find_rev, steady_rev, "streaming delta must bump transcript_find_rev");
        aiden_feature_transcript::list::sync_with_tx(&mut app, Some(&mut tx));
        assert_eq!(app.transcript_ui.find.full_fingerprint_count, 0);
        assert_eq!(app.transcript_ui.find.scan_count, 2);
        assert!(app.transcript_ui.find.total >= 3);

        // 4) Persisted message append + reload bumps rev and rescans once.
        app.transcript_ui.find.last_refresh_ms = None;
        app.turns.live.remove(&chat_id);
        app.services
            .chats
            .append_message(
                &chat_id,
                &json!({ "role": "user", "content": "Saved needle four." }),
                aiden_chats::AppendMeta::default(),
            )
            .expect("append third");
        app.reload_transcript();
        app.sync();
        aiden_feature_transcript::list::sync_with_tx(&mut app, Some(&mut tx));
        assert_eq!(app.transcript_ui.find.full_fingerprint_count, 0);
        assert_eq!(app.transcript_ui.find.scan_count, 3);
        assert_eq!(app.transcript_ui.find.total, 3);

        // 5) Empty chat uses `empty_state_fingerprint` without falling back to full hashes.
        app.navigate(Route::Home);
        app.sync();
        aiden_feature_transcript::list::sync_with_tx(&mut app, Some(&mut tx));
        app.transcript_ui.find.open = true;
        app.transcript_ui.find.last_refresh_ms = None;
        app.transcript_ui.find.query.text = "couldn’t be loaded".to_owned();
        aiden_feature_transcript::list::sync_with_tx(&mut app, Some(&mut tx));
        assert_eq!(app.transcript_ui.find.full_fingerprint_count, 0);
        assert_eq!(app.transcript_ui.find.total, 0);
        let empty_scans = app.transcript_ui.find.scan_count;
        app.sync();
        aiden_feature_transcript::list::sync_with_tx(&mut app, Some(&mut tx));
        assert_eq!(app.transcript_ui.find.scan_count, empty_scans, "steady empty chat must not rescan");
        app.transcript_ui.find.last_refresh_ms = None;
        app.chat_load_failed = true;
        app.sync();
        aiden_feature_transcript::list::sync_with_tx(&mut app, Some(&mut tx));
        assert_eq!(app.transcript_ui.find.full_fingerprint_count, 0);
        assert_eq!(app.transcript_ui.find.scan_count, empty_scans + 1);
        assert!(app.transcript_ui.find.total > 0, "load error text must be searchable");
    }
}
