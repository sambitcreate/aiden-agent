//! port-of: renderer/quick-chat/floating-chat-app.test.tsx

use aiden_desktop::quick_chat::state::{
    ChatMetadataUpdate, CreateFirstMessageReq, FloatingChatState, PendingModelSaveOutcome, PendingSliderSaveOutcome,
    QuickChatAgentSlider, QuickChatAgentSliderStop, QuickChatAttachment, QuickChatChat, QuickChatHost,
    QuickChatMessage, QuickChatModels, QuickChatProvider, QuickChatSettingsData, QuickChatWorkspace,
    StartGenerationReq, StartGenerationResult, apply_chat_metadata_update, finish_model_save,
    finish_slider_reassignment, flush_stream_frame, on_chat_delta, on_chat_done, on_chat_metadata_updated,
    on_handoff_complete, on_quick_chat_hidden, on_quick_chat_opened, on_settings_controls_changed, slider_view,
    sync_from_host,
};
use aiden_desktop::quick_chat::view::{
    AGENT_SLIDER_KEY, ATTACH_BTN_KEY, DISCARD_BTN_KEY, EXPAND_MODAL_KEY, EXPAND_STARTER_KEY, INPUT_KEY, MINI_MODAL_KEY,
    MODEL_DIALOG_KEY, MODEL_TRIGGER_KEY, SAVE_BTN_KEY, SEND_BTN_KEY, STAGE_STARTER_KEY, STATUS_PILL_KEY, STOP_BTN_KEY,
    TARGET_CHIP_KEY, TARGET_POPOVER_KEY, floating_chat_view,
};
use aiden_kernel::composer_keys::ComposerKeys;
use aiden_rune_test::Harness;
use aiden_shell_core::quick_chat::{
    QuickChatDefaultPersistence, QuickChatExpandRequest, QuickChatExpandResult, QuickChatHandoffCompletePayload,
    QuickChatWindowMode,
};
use aiden_theme::Scheme;
use aiden_ui::{Motion, Pal, Type};
use rune::{Cx, El, TextEdit};

mod message_box;

#[derive(Debug, Clone, PartialEq)]
enum Call {
    SetMode(QuickChatWindowMode),
    Hide,
    SuppressBlur(u64),
    ExpandToMain(QuickChatExpandRequest),
    CreateWithFirstMessage(CreateFirstMessageReq),
    AppendMessage(String, String),
    PromoteEphemeral(String),
    AttachWorkspace(String, String),
    RemoveChat(String),
    SetChatModel(String, String, String, Option<String>),
    SetAgentSlider(QuickChatAgentSlider),
    StartGeneration(StartGenerationReq),
    CancelGeneration(String),
}

struct FakeQuickChatHost {
    state: FloatingChatState,
    settings: QuickChatSettingsData,
    providers: Vec<QuickChatProvider>,
    workspaces: Vec<QuickChatWorkspace>,
    calls: Vec<Call>,
    fail_first_create: bool,
    create_attempts: usize,
    toasts: Vec<String>,
    reject_start: Option<String>,
    fail_first_expand: bool,
    expand_attempts: usize,
    picked_attachments: Vec<QuickChatAttachment>,
    hold_model_save: bool,
    refuse_model_save: bool,
    hold_slider_save: bool,
    models: QuickChatModels,
    keys: ComposerKeys,
    compact: bool,
}

impl FakeQuickChatHost {
    fn new() -> Self {
        let mut host = Self {
            state: FloatingChatState { visible: true, ..FloatingChatState::default() },
            settings: QuickChatSettingsData {
                last_provider_id: Some("lmstudio".to_owned()),
                last_model: Some("local-model".to_owned()),
                last_thinking_level: None,
                quick_chat_default_persistence: Some(QuickChatDefaultPersistence::Ephemeral),
                quick_chat_keep_open_on_blur: true,
                last_workspace_id: None,
                agent_slider: None,
            },
            providers: vec![QuickChatProvider {
                id: "lmstudio".to_owned(),
                label: "LM Studio".to_owned(),
                models: vec!["local-model".to_owned()],
                needs_key: false,
                has_key: false,
            }],
            workspaces: vec![
                QuickChatWorkspace {
                    id: "default".to_owned(),
                    name: "No workspace".to_owned(),
                    folder_path: "/tmp/nows".to_owned(),
                    no_workspace: true,
                },
                QuickChatWorkspace {
                    id: "ws-project".to_owned(),
                    name: "My App".to_owned(),
                    folder_path: "/Users/dev/my-app".to_owned(),
                    no_workspace: false,
                },
            ],
            calls: Vec::new(),
            fail_first_create: false,
            create_attempts: 0,
            toasts: Vec::new(),
            reject_start: None,
            fail_first_expand: false,
            expand_attempts: 0,
            picked_attachments: Vec::new(),
            hold_model_save: false,
            refuse_model_save: false,
            hold_slider_save: false,
            models: QuickChatModels::default(),
            keys: ComposerKeys::defaults(aiden_core::Platform::MacOs),
            compact: false,
        };
        sync_from_host(&mut host);
        host
    }
}

impl QuickChatHost for FakeQuickChatHost {
    fn qc_state(&self) -> &FloatingChatState {
        &self.state
    }
    fn qc_state_mut(&mut self) -> &mut FloatingChatState {
        &mut self.state
    }
    fn qc_settings(&self) -> QuickChatSettingsData {
        self.settings.clone()
    }
    fn qc_providers(&self) -> Vec<QuickChatProvider> {
        self.providers.clone()
    }
    fn qc_workspaces(&self) -> Vec<QuickChatWorkspace> {
        self.workspaces.clone()
    }
    fn qc_composer_keys(&self) -> ComposerKeys {
        self.keys.clone()
    }
    fn qc_compact_stage(&self) -> bool {
        self.compact
    }
    fn qc_look(&self) -> (Pal, Type, Motion) {
        (Pal::fallback(Scheme::Light), Type::at(14.0, 12.0), Motion::new(true))
    }
    fn qc_set_mode(&mut self, mode: QuickChatWindowMode) {
        self.calls.push(Call::SetMode(mode));
    }
    fn qc_hide(&mut self) {
        self.calls.push(Call::Hide);
    }
    fn qc_suppress_blur(&mut self, ms: u64) {
        self.calls.push(Call::SuppressBlur(ms));
    }
    fn qc_expand_to_main(&mut self, req: QuickChatExpandRequest) -> QuickChatExpandResult {
        self.expand_attempts += 1;
        self.calls.push(Call::ExpandToMain(req));
        if self.fail_first_expand && self.expand_attempts == 1 {
            QuickChatExpandResult { ok: false }
        } else {
            QuickChatExpandResult { ok: true }
        }
    }
    fn qc_create_no_workspace(&mut self) -> Result<QuickChatWorkspace, String> {
        Ok(QuickChatWorkspace {
            id: "nows-ephemeral-1".to_owned(),
            name: "No workspace".to_owned(),
            folder_path: "/tmp/nows-ephemeral-1".to_owned(),
            no_workspace: true,
        })
    }
    fn qc_new_chat_id(&self) -> String {
        format!("new-chat-{}", self.create_attempts + 1)
    }
    fn qc_toast_error(&mut self, message: &str) {
        self.toasts.push(message.to_owned());
    }
    fn qc_create_with_first_message(&mut self, req: CreateFirstMessageReq) -> Result<QuickChatChat, String> {
        self.create_attempts += 1;
        self.calls.push(Call::CreateWithFirstMessage(req.clone()));
        if self.fail_first_create && self.create_attempts == 1 {
            return Err("Disk full".to_owned());
        }
        Ok(QuickChatChat {
            id: req.draft_id,
            workspace_id: req.workspace_id,
            ephemeral: req.ephemeral,
            title: req.content.clone(),
            provider_id: req.provider_id,
            model: req.model,
            thinking_level: req.thinking_level,
            messages: vec![QuickChatMessage {
                id: "m-user-1".to_owned(),
                role: "user".to_owned(),
                content: req.content,
                created_at: 10,
            }],
            created_at: 10,
            updated_at: 10,
        })
    }
    fn qc_append_message(
        &mut self,
        chat_id: &str,
        content: &str,
        _attachments: &[QuickChatAttachment],
    ) -> Result<QuickChatChat, String> {
        self.calls.push(Call::AppendMessage(chat_id.to_owned(), content.to_owned()));
        let mut chat = self.state.chat.clone().unwrap_or(QuickChatChat {
            id: chat_id.to_owned(),
            workspace_id: "nows-ephemeral-1".to_owned(),
            ephemeral: true,
            title: content.to_owned(),
            provider_id: "lmstudio".to_owned(),
            model: "local-model".to_owned(),
            thinking_level: None,
            messages: Vec::new(),
            created_at: 10,
            updated_at: 11,
        });
        chat.messages.push(QuickChatMessage {
            id: format!("m-user-{}", chat.messages.len() + 1),
            role: "user".to_owned(),
            content: content.to_owned(),
            created_at: 11,
        });
        Ok(chat)
    }
    fn qc_promote_ephemeral(&mut self, chat_id: &str) -> Result<Option<QuickChatChat>, String> {
        self.calls.push(Call::PromoteEphemeral(chat_id.to_owned()));
        Ok(Some(QuickChatChat {
            id: chat_id.to_owned(),
            workspace_id: "nows-ephemeral-1".to_owned(),
            ephemeral: false,
            title: "Saved quick chat".to_owned(),
            provider_id: "lmstudio".to_owned(),
            model: "local-model".to_owned(),
            thinking_level: None,
            messages: vec![QuickChatMessage {
                id: "m-user-1".to_owned(),
                role: "user".to_owned(),
                content: "Hello floating".to_owned(),
                created_at: 10,
            }],
            created_at: 10,
            updated_at: 12,
        }))
    }
    fn qc_attach_workspace(&mut self, chat_id: &str, workspace_id: &str) -> Result<Option<QuickChatChat>, String> {
        self.calls.push(Call::AttachWorkspace(chat_id.to_owned(), workspace_id.to_owned()));
        let mut chat = self.state.chat.clone().unwrap();
        chat.workspace_id = workspace_id.to_owned();
        chat.ephemeral = false;
        Ok(Some(chat))
    }
    fn qc_remove_chat(&mut self, chat_id: &str) -> Result<(), String> {
        self.calls.push(Call::RemoveChat(chat_id.to_owned()));
        Ok(())
    }
    fn qc_set_chat_model(
        &mut self,
        chat_id: &str,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
    ) -> PendingModelSaveOutcome {
        self.calls.push(Call::SetChatModel(
            chat_id.to_owned(),
            provider_id.to_owned(),
            model.to_owned(),
            thinking_level.map(str::to_owned),
        ));
        if self.hold_model_save {
            return PendingModelSaveOutcome::Pending;
        }
        if self.refuse_model_save {
            return PendingModelSaveOutcome::Immediate(Err("This chat is busy.".to_owned()));
        }
        let mut chat = self.state.chat.clone().unwrap();
        chat.provider_id = provider_id.to_owned();
        chat.model = model.to_owned();
        chat.thinking_level = thinking_level.map(str::to_owned);
        PendingModelSaveOutcome::Immediate(Ok(chat))
    }
    fn qc_set_agent_slider(&mut self, slider: QuickChatAgentSlider) -> PendingSliderSaveOutcome {
        self.calls.push(Call::SetAgentSlider(slider.clone()));
        self.settings.agent_slider = Some(slider.clone());
        if self.hold_slider_save {
            return PendingSliderSaveOutcome::Pending;
        }
        PendingSliderSaveOutcome::Immediate(Ok(slider))
    }
    fn qc_start_generation(&mut self, req: StartGenerationReq) -> StartGenerationResult {
        self.calls.push(Call::StartGeneration(req.clone()));
        if let Some(err) = &self.reject_start {
            StartGenerationResult {
                stream_id: req.stream_id,
                accepted: false,
                started: false,
                error: Some(err.clone()),
            }
        } else {
            StartGenerationResult { stream_id: req.stream_id, accepted: true, started: true, error: None }
        }
    }
    fn qc_cancel_generation(&mut self, stream_id: &str) {
        self.calls.push(Call::CancelGeneration(stream_id.to_owned()));
    }
    fn qc_pick_attachments(&mut self) -> Vec<QuickChatAttachment> {
        self.picked_attachments.clone()
    }
    fn qc_models(&self) -> &QuickChatModels {
        &self.models
    }
    fn qc_refresh_models(&mut self) {
        // The same providers and slider, as the main window's picker reads them.
        self.models = QuickChatModels {
            providers: self
                .providers
                .iter()
                .map(|p| aiden_provider_prefs::types::Provider {
                    id: p.id.clone(),
                    kind: "openai".to_owned(),
                    label: p.label.clone(),
                    models: p.models.clone(),
                    needs_key: p.needs_key,
                    has_key: p.has_key,
                    ..Default::default()
                })
                .collect(),
            catalog: Some(Default::default()),
            hidden: None,
            slider: self.settings.agent_slider.as_ref().map(slider_view),
            preferences: Default::default(),
            settings_loaded: true,
        };
    }
}

aiden_desktop::impl_quick_chat_models_host!(FakeQuickChatHost);

/// The conversation's words. The window draws them with the main transcript; these tests only read them.
fn messages(s: &FakeQuickChatHost) -> El {
    let st = &s.state;
    let said = st.chat.iter().flat_map(|chat| chat.messages.iter().map(|m| m.content.clone()));
    rune::col()
        .children(said.chain(st.streaming_text.clone()).chain(st.error.clone()).map(rune::text).collect::<Vec<_>>())
}

fn mount(host: FakeQuickChatHost) -> Harness<FakeQuickChatHost> {
    fn view(s: &FakeQuickChatHost, _cx: &mut Cx<FakeQuickChatHost>) -> El {
        floating_chat_view(s, || messages(s), None)
    }
    Harness::mount(host, view, (640.0, 720.0), false)
}

fn all_text(h: &Harness<FakeQuickChatHost>) -> String {
    h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ")
}

/// `trigger.getAttribute("aria-label")`: the model trigger's name, read even while the open
/// popover makes the rest of the window inert.
fn trigger_label(h: &Harness<FakeQuickChatHost>) -> String {
    behind_popover(h, MODEL_TRIGGER_KEY).label.expect("the model trigger")
}

/// An element of the window that an open popover makes inert.
fn behind_popover(h: &Harness<FakeQuickChatHost>, key: &str) -> rune::ElementInfo {
    let named = |k: &str| k == key || k.ends_with(&format!("/{key}"));
    h.elements().into_iter().find(|e| e.key.as_deref().is_some_and(named)).expect(key)
}

/// `fireEvent.click(sendButton)`. jsdom's click reaches Send while the Agent Slider popover stays
/// open; a Rune popover holds pointer input until it closes, so with the popover open this runs
/// the Send button's own handler and leaves the popover open, as the TS test does.
fn click_send(h: &mut Harness<FakeQuickChatHost>) {
    if h.state().state.models_ui.popover.open {
        h.update(|s, _| aiden_desktop::quick_chat::state::handle_send(s));
    } else {
        assert!(h.click(SEND_BTN_KEY));
    }
}

fn set_input(h: &mut Harness<FakeQuickChatHost>, text: &str) {
    h.update(|s, _| s.state.input = TextEdit::new(text));
}

fn is_disabled(h: &Harness<FakeQuickChatHost>, key: &str) -> bool {
    fn walk(v: &serde_json::Value, key: &str) -> Option<bool> {
        if v.get("key").and_then(|k| k.as_str()).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            let disabled = v
                .get("states")
                .and_then(|s| s.as_array())
                .is_some_and(|arr| arr.iter().any(|s| s.as_str() == Some("disabled")));
            return Some(disabled);
        }
        v.get("children").and_then(|c| c.as_array())?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key).unwrap_or(false)
}

/// ts: State 1 starter defaults to Temporary, omits Share screen, and morphs to State 2 modal on send
#[test]
fn state_1_starter_defaults_to_temporary_omits_share_screen_and_morphs_to_state_2_modal_on_send() {
    let mut h = mount(FakeQuickChatHost::new());
    assert!(h.by_key(INPUT_KEY).is_some());
    // `aria-label={`Chat mode: ${targetChipLabel(…)}`}` (`floating-composer.tsx:488`).
    assert_eq!(h.by_key(TARGET_CHIP_KEY).unwrap().name(), Some("Chat mode: Temporary"));
    assert!(!all_text(&h).to_lowercase().contains("share screen"));

    set_input(&mut h, "Explain event loop");
    assert!(!is_disabled(&h, SEND_BTN_KEY));
    assert!(h.click(SEND_BTN_KEY));
    assert!(h.by_key(MINI_MODAL_KEY).is_some());

    assert!(h.state().calls.contains(&Call::SetMode(QuickChatWindowMode::Modal)));
    let create_req = h
        .state()
        .calls
        .iter()
        .find_map(|c| match c {
            Call::CreateWithFirstMessage(r) => Some(r.clone()),
            _ => None,
        })
        .expect("must persist ephemeral chat on first send");
    assert!(create_req.ephemeral);

    let stream_id = h
        .state()
        .calls
        .iter()
        .find_map(|c| match c {
            Call::StartGeneration(r) => Some(r.stream_id.clone()),
            _ => None,
        })
        .expect("must start generation");

    h.update(|s, _| {
        on_chat_delta(s, &stream_id, "The event loop coordinates tasks.\n\n");
        flush_stream_frame(s);
    });
    assert!(all_text(&h).contains("The event loop coordinates tasks."));

    h.update(|s, _| on_chat_done(s, &stream_id, "The event loop coordinates tasks."));

    assert!(h.click(STATUS_PILL_KEY));
    assert!(h.click(SAVE_BTN_KEY));
    assert!(h.state().calls.iter().any(|c| matches!(c, Call::PromoteEphemeral(_))));
    assert_eq!(h.state().toasts, ["Saved to Chats."]);
}

/// ts: a burst of streamed tokens reaches the screen once per frame, in full and in order
#[test]
fn a_burst_of_streamed_tokens_reaches_the_screen_once_per_frame_in_full_and_in_order() {
    let mut h = mount(FakeQuickChatHost::new());
    set_input(&mut h, "Count to five");
    assert!(h.click(SEND_BTN_KEY));
    let stream_id = h
        .state()
        .calls
        .iter()
        .find_map(|c| match c {
            Call::StartGeneration(r) => Some(r.stream_id.clone()),
            _ => None,
        })
        .unwrap();

    for delta in ["One, ", "two, ", "three, ", "four, ", "five.\n\n"] {
        h.update(|s, _| on_chat_delta(s, &stream_id, delta));
    }
    assert!(!all_text(&h).contains("One,"), "nothing renders per token before frame flush");

    h.update(|s, _| flush_stream_frame(s));
    assert!(all_text(&h).contains("One, two, three, four, five."));
}

/// ts: Expand mid-stream hands off cleanly and quickChat:handoff-complete resets to State 1 without cancelling
#[test]
fn expand_mid_stream_hands_off_cleanly_and_handoff_complete_resets_to_state_1_without_cancelling() {
    let mut h = mount(FakeQuickChatHost::new());
    set_input(&mut h, "Stream then expand");
    assert!(h.click(SEND_BTN_KEY));
    assert!(h.by_key(MINI_MODAL_KEY).is_some());

    assert!(h.click(EXPAND_MODAL_KEY));
    assert!(h.state().calls.iter().any(|c| matches!(c, Call::ExpandToMain(QuickChatExpandRequest::Chat { .. }))));

    h.update(|s, _| on_handoff_complete(s, QuickChatHandoffCompletePayload::Chat { chat_id: "any".to_owned() }));
    assert!(h.by_key(STAGE_STARTER_KEY).is_some());
    assert!(
        !h.state().calls.iter().any(|c| matches!(c, Call::CancelGeneration(_))),
        "handoff-complete must NOT cancel the transferred stream"
    );
}

/// ts: createWithFirstMessage failure rolls back to State 1 and retrying Send succeeds cleanly
#[test]
fn create_with_first_message_failure_rolls_back_to_state_1_and_retrying_send_succeeds_cleanly() {
    let mut host = FakeQuickChatHost::new();
    host.fail_first_create = true;
    let mut h = mount(host);

    set_input(&mut h, "Retry this prompt");
    assert!(h.click(SEND_BTN_KEY));
    assert!(h.by_key(STAGE_STARTER_KEY).is_some());
    assert_eq!(h.state().state.input.text, "Retry this prompt");
    assert_eq!(h.state().toasts, ["Disk full"], "`toast.error(message)`");

    assert!(h.click(SEND_BTN_KEY));
    assert!(h.by_key(MINI_MODAL_KEY).is_some());
    assert_eq!(h.state().calls.iter().filter(|c| matches!(c, Call::CreateWithFirstMessage(_))).count(), 2);
    assert_eq!(h.state().calls.iter().filter(|c| matches!(c, Call::AppendMessage(_, _))).count(), 0);
}

/// ts: rejected chat:start clears Thinking state and displays error, and Discard cancels + removes ephemeral chat
#[test]
fn rejected_chat_start_clears_thinking_state_and_displays_error_and_discard_removes_ephemeral_chat() {
    let mut host = FakeQuickChatHost::new();
    host.reject_start = Some("Provider is busy.".to_owned());
    let mut h = mount(host);

    set_input(&mut h, "Trigger rejection");
    assert!(h.click(SEND_BTN_KEY));
    assert!(all_text(&h).contains("Generation was rejected"));
    assert!(h.by_key(STOP_BTN_KEY).is_none());

    assert!(h.click(STATUS_PILL_KEY));
    assert!(h.click(DISCARD_BTN_KEY));
    assert!(h.by_key(STAGE_STARTER_KEY).is_some());
    assert!(h.state().calls.iter().any(|c| matches!(c, Call::RemoveChat(_))));
}

/// ts: failed expandToMain unlocks Expand button and Stop clears queued follow-ups without auto-sending
#[test]
fn failed_expand_to_main_unlocks_expand_button_and_stop_clears_queued_follow_ups_without_auto_sending() {
    let mut host = FakeQuickChatHost::new();
    host.fail_first_expand = true;
    let mut h = mount(host);

    set_input(&mut h, "First turn");
    assert!(h.click(SEND_BTN_KEY));
    assert!(h.by_key(MINI_MODAL_KEY).is_some());

    assert!(h.click(EXPAND_MODAL_KEY));
    assert!(!is_disabled(&h, EXPAND_MODAL_KEY));

    set_input(&mut h, "Queued follow-up");
    assert!(h.click(SEND_BTN_KEY));
    assert!(all_text(&h).contains("1 follow-up queued"));

    assert!(h.click(STOP_BTN_KEY));
    let stream_id = h
        .state()
        .calls
        .iter()
        .find_map(|c| match c {
            Call::StartGeneration(r) => Some(r.stream_id.clone()),
            _ => None,
        })
        .unwrap();
    h.update(|s, _| on_chat_done(s, &stream_id, ""));

    assert_eq!(h.state().calls.iter().filter(|c| matches!(c, Call::CancelGeneration(_))).count(), 1);
    assert_eq!(h.state().calls.iter().filter(|c| matches!(c, Call::AppendMessage(_, _))).count(), 0);
    assert_eq!(h.state().state.input.text, "Queued follow-up");
}

/// ts: State 1 draft Expand preserves ephemeral flag and Stop restores queued attachments
#[test]
fn state_1_draft_expand_preserves_ephemeral_flag_and_stop_restores_queued_attachments() {
    let mut host = FakeQuickChatHost::new();
    host.picked_attachments = vec![QuickChatAttachment {
        id: "att-1".to_owned(),
        name: "notes.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        size: 12,
        text: Some("hello notes".to_owned()),
        kind: "text".to_owned(),
        data: None,
    }];
    let mut h = mount(host);

    set_input(&mut h, "Keep me temporary");
    assert!(h.click(EXPAND_STARTER_KEY));
    let draft_expand = h
        .state()
        .calls
        .iter()
        .find_map(|c| match c {
            Call::ExpandToMain(QuickChatExpandRequest::Draft { ephemeral, .. }) => Some(*ephemeral),
            _ => None,
        })
        .expect("must invoke draft expandToMain");
    assert!(draft_expand, "expanding State 1 Temporary draft must preserve ephemeral: true");

    h.update(|s, _| on_handoff_complete(s, QuickChatHandoffCompletePayload::Draft));
    set_input(&mut h, "Start stream");
    assert!(h.click(SEND_BTN_KEY));
    assert!(h.by_key(MINI_MODAL_KEY).is_some());

    assert!(h.click(ATTACH_BTN_KEY));
    assert!(all_text(&h).contains("notes.txt"));
    set_input(&mut h, "Follow-up with file");
    assert!(h.click(SEND_BTN_KEY));
    assert!(all_text(&h).contains("1 follow-up queued"));

    assert!(h.click(STOP_BTN_KEY));
    assert_eq!(h.state().state.input.text, "Follow-up with file");
    assert!(all_text(&h).contains("notes.txt"), "Stop must restore queued attachments into the composer");
}

/// ts: lastWorkspace default persistence reads shared main-process lastWorkspaceId even when Quick Chat localStorage is isolated
#[test]
fn last_workspace_default_persistence_reads_shared_main_process_last_workspace_id() {
    let mut host = FakeQuickChatHost::new();
    host.settings.quick_chat_default_persistence = Some(QuickChatDefaultPersistence::LastWorkspace);
    host.settings.last_workspace_id = Some("ws-second".to_owned());
    host.workspaces.push(QuickChatWorkspace {
        id: "ws-second".to_owned(),
        name: "Second Project".to_owned(),
        folder_path: "/Users/dev/second-project".to_owned(),
        no_workspace: false,
    });
    sync_from_host(&mut host);
    let h = mount(host);
    assert!(h.by_key(TARGET_CHIP_KEY).unwrap().name().unwrap().contains("Second Project"));
}

/// ts: lastWorkspace updates immediately when a delayed settings write lands via settings:controls-changed
#[test]
fn last_workspace_updates_immediately_when_delayed_settings_write_lands() {
    let mut host = FakeQuickChatHost::new();
    host.settings.quick_chat_default_persistence = Some(QuickChatDefaultPersistence::LastWorkspace);
    host.settings.last_workspace_id = Some("ws-project".to_owned());
    host.workspaces.push(QuickChatWorkspace {
        id: "ws-second".to_owned(),
        name: "Second Project".to_owned(),
        folder_path: "/Users/dev/second-project".to_owned(),
        no_workspace: false,
    });
    sync_from_host(&mut host);
    let mut h = mount(host);
    assert!(h.by_key(TARGET_CHIP_KEY).unwrap().name().unwrap().contains("My App"));

    h.update(|s, _| {
        s.settings.last_workspace_id = Some("ws-second".to_owned());
        on_settings_controls_changed(s);
    });
    assert!(h.by_key(TARGET_CHIP_KEY).unwrap().name().unwrap().contains("Second Project"));
}

/// ts: auto-title chats:metadata-updated preserves Temporary state until explicit ephemeral: false
#[test]
fn auto_title_chats_metadata_updated_preserves_temporary_state_until_explicit_ephemeral_false() {
    let temp_chat = QuickChatChat {
        id: "chat-temp-1".to_owned(),
        workspace_id: "nows-1".to_owned(),
        ephemeral: true,
        title: "New chat".to_owned(),
        provider_id: "lmstudio".to_owned(),
        model: "local-model".to_owned(),
        thinking_level: None,
        messages: Vec::new(),
        created_at: 1,
        updated_at: 1,
    };

    let titled_with_flag = apply_chat_metadata_update(
        temp_chat,
        &ChatMetadataUpdate {
            chat_id: "chat-temp-1".to_owned(),
            workspace_id: Some("nows-1".to_owned()),
            title: "Refactor auth flow".to_owned(),
            updated_at: 2,
            ephemeral: Some(true),
            thinking_level: None,
        },
    );
    assert_eq!(titled_with_flag.title, "Refactor auth flow");
    assert!(titled_with_flag.ephemeral);

    let titled_omitted = apply_chat_metadata_update(
        titled_with_flag,
        &ChatMetadataUpdate {
            chat_id: "chat-temp-1".to_owned(),
            workspace_id: Some("nows-1".to_owned()),
            title: "Auth notes".to_owned(),
            updated_at: 3,
            ephemeral: None,
            thinking_level: None,
        },
    );
    assert_eq!(titled_omitted.title, "Auth notes");
    assert!(titled_omitted.ephemeral);

    let promoted = apply_chat_metadata_update(
        titled_omitted,
        &ChatMetadataUpdate {
            chat_id: "chat-temp-1".to_owned(),
            workspace_id: Some("ws-project".to_owned()),
            title: "Auth notes".to_owned(),
            updated_at: 4,
            ephemeral: Some(false),
            thinking_level: None,
        },
    );
    assert_eq!(promoted.workspace_id, "ws-project");
    assert!(!promoted.ephemeral);
}

/// ts: external hide and reopen close already-open starter pickers and restore starter mode
#[test]
fn external_hide_and_reopen_close_already_open_starter_pickers_and_restore_starter_mode() {
    let mut h = mount(FakeQuickChatHost::new());
    assert!(!is_disabled(&h, MODEL_TRIGGER_KEY));

    // 1. Open target dropdown.
    assert!(h.click(TARGET_CHIP_KEY));
    assert!(h.by_key(TARGET_POPOVER_KEY).is_some());
    assert!(h.state().calls.contains(&Call::SetMode(QuickChatWindowMode::StarterPopover)));

    // External hide closes target dropdown immediately.
    h.update(|s, _| on_quick_chat_hidden(s));
    assert!(h.by_key(TARGET_POPOVER_KEY).is_none());

    // Reopening keeps target picker closed.
    h.update(|s, _| on_quick_chat_opened(s));
    assert!(h.by_key(TARGET_POPOVER_KEY).is_none());

    // 2. Open model picker until "Choose agent" dialog is mounted.
    assert!(h.click(MODEL_TRIGGER_KEY));
    assert!(h.by_role("dialog", "Choose agent").is_some());

    // Reopening closes model popover AND syncs main back to compact starter mode.
    let before = h.state().calls.iter().filter(|c| matches!(c, Call::SetMode(_))).count();
    h.update(|s, _| on_quick_chat_opened(s));
    assert!(h.by_key(MODEL_DIALOG_KEY).is_none());
    let after_modes: Vec<QuickChatWindowMode> = h
        .state()
        .calls
        .iter()
        .filter_map(|c| match c {
            Call::SetMode(m) => Some(*m),
            _ => None,
        })
        .skip(before)
        .collect();
    assert_eq!(after_modes, vec![QuickChatWindowMode::Starter]);

    // Clicking model trigger after reopen opens cleanly again.
    assert!(h.click(MODEL_TRIGGER_KEY));
    assert!(h.by_role("dialog", "Choose agent").is_some());
}

/// ts: external hide and reopen preserve State 2 mini-modal stage and draft without resetting to starter
#[test]
fn external_hide_and_reopen_preserve_state_2_mini_modal_stage_and_draft_without_resetting_to_starter() {
    let mut h = mount(FakeQuickChatHost::new());
    set_input(&mut h, "Keep modal alive across hide");
    assert!(h.click(SEND_BTN_KEY));
    assert!(h.by_key(MINI_MODAL_KEY).is_some());

    set_input(&mut h, "Unsent follow-up");
    let mode_count_before = h.state().calls.iter().filter(|c| matches!(c, Call::SetMode(_))).count();

    h.update(|s, _| on_quick_chat_hidden(s));
    h.update(|s, _| on_quick_chat_opened(s));

    assert!(h.by_key(MINI_MODAL_KEY).is_some());
    assert!(h.by_key(STAGE_STARTER_KEY).is_none());
    assert_eq!(h.state().state.input.text, "Unsent follow-up");
    let mode_count_after = h.state().calls.iter().filter(|c| matches!(c, Call::SetMode(_))).count();
    assert_eq!(mode_count_after, mode_count_before);
}

/// ts: an Agent Slider stop picked in Quick Chat sends its effort with the first message, the turn and later picks
#[test]
fn agent_slider_stop_picked_in_quick_chat_sends_effort_with_first_message_turn_and_later_picks() {
    let mut host = FakeQuickChatHost::new();
    host.settings.agent_slider = Some(QuickChatAgentSlider {
        home_stop_id: "quick".to_owned(),
        stops: vec![
            QuickChatAgentSliderStop {
                id: "quick".to_owned(),
                label: "Quick".to_owned(),
                provider_id: Some("lmstudio".to_owned()),
                model: Some("local-model".to_owned()),
                thinking_level: None,
            },
            QuickChatAgentSliderStop {
                id: "deep".to_owned(),
                label: "Deep".to_owned(),
                provider_id: Some("lmstudio".to_owned()),
                model: Some("local-model".to_owned()),
                thinking_level: Some("high".to_owned()),
            },
            QuickChatAgentSliderStop {
                id: "spare".to_owned(),
                label: "Spare".to_owned(),
                provider_id: None,
                model: None,
                thinking_level: None,
            },
        ],
    });
    sync_from_host(&mut host);
    let mut h = mount(host);

    // Open Agent Slider and step right to Deep (thinkingLevel: "high").
    assert!(trigger_label(&h).contains("Quick on the Agent Slider"));
    assert!(h.click(MODEL_TRIGGER_KEY));
    assert!(h.by_role("slider", "Agent Slider").is_some());
    h.focus(AGENT_SLIDER_KEY);
    h.press("ArrowRight");
    assert!(trigger_label(&h).contains("Deep on the Agent Slider"));

    // Send first message -> carries thinkingLevel: "high" on both create and start.
    set_input(&mut h, "Think hard");
    click_send(&mut h);
    let create = h
        .state()
        .calls
        .iter()
        .find_map(|c| match c {
            Call::CreateWithFirstMessage(r) => Some(r.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(create.thinking_level.as_deref(), Some("high"));
    let start = h
        .state()
        .calls
        .iter()
        .find_map(|c| match c {
            Call::StartGeneration(r) => Some(r.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(start.thinking_level.as_deref(), Some("high"));
    let chat_id = create.draft_id.clone();

    // Finish turn, then step left to Quick -> saves chats:setModel with thinking_level = None.
    h.update(|s, _| on_chat_done(s, &start.stream_id, "Done."));
    assert!(trigger_label(&h).contains("Deep on the Agent Slider"));
    if h.by_key(AGENT_SLIDER_KEY).is_none() {
        assert!(h.click(MODEL_TRIGGER_KEY));
    }
    h.focus(AGENT_SLIDER_KEY);
    h.press("ArrowLeft");
    assert!(h.state().calls.iter().any(|c| matches!(
        c,
        Call::SetChatModel(id, p, m, None) if id == &chat_id && p == "lmstudio" && m == "local-model"
    )));
    assert!(trigger_label(&h).contains("Quick on the Agent Slider"));

    // Main reconciled the chat's level -> slider follows what ran.
    h.update(|s, _| {
        on_chat_metadata_updated(
            s,
            &ChatMetadataUpdate {
                chat_id: chat_id.clone(),
                workspace_id: None,
                title: "Think hard".to_owned(),
                updated_at: 20,
                ephemeral: None,
                thinking_level: Some(Some("high".to_owned())),
            },
        );
    });
    assert!(trigger_label(&h).contains("Deep on the Agent Slider"));

    // Hold chats:setModel save: Send waits for the pick's save, second pick cannot overtake,
    // trigger is disabled while sending, Escape closes popover.
    h.update(|s, _| s.hold_model_save = true);
    if h.by_key(AGENT_SLIDER_KEY).is_none() {
        assert!(h.click(MODEL_TRIGGER_KEY));
    }
    h.focus(AGENT_SLIDER_KEY);
    h.press("ArrowLeft");
    set_input(&mut h, "Now quickly");
    click_send(&mut h);
    assert!(!h.state().calls.iter().any(|c| matches!(c, Call::AppendMessage(_, _))));
    let saves_before_late = h.state().calls.iter().filter(|c| matches!(c, Call::SetChatModel(..))).count();
    h.focus(AGENT_SLIDER_KEY);
    h.press("ArrowRight");
    assert_eq!(h.state().calls.iter().filter(|c| matches!(c, Call::SetChatModel(..))).count(), saves_before_late);
    assert!(trigger_label(&h).contains("Quick on the Agent Slider"));
    h.press("Escape");
    assert!(h.by_key(AGENT_SLIDER_KEY).is_none());
    // The open dialog keeps the trigger out of the accessibility tree; with it closed (the send
    // still held) the trigger reads disabled.
    assert!(is_disabled(&h, MODEL_TRIGGER_KEY));

    // Release held model save -> follow-up runs on Quick (no thinking_level).
    h.update(|s, _| {
        s.hold_model_save = false;
        let mut chat = s.state.chat.clone().unwrap();
        chat.thinking_level = None;
        finish_model_save(s, Ok(chat));
    });
    assert!(h.state().calls.iter().any(|c| matches!(c, Call::AppendMessage(_, _))));
    let last_turn = h
        .state()
        .calls
        .iter()
        .rev()
        .find_map(|c| match c {
            Call::StartGeneration(r) => Some(r.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(last_turn.thinking_level, None);
    h.update(|s, _| on_chat_done(s, &last_turn.stream_id, "Done."));

    // Refused pick -> reverts slider back to Quick.
    h.update(|s, _| s.refuse_model_save = true);
    assert!(h.click(MODEL_TRIGGER_KEY));
    h.focus(AGENT_SLIDER_KEY);
    h.press("ArrowRight");
    assert!(trigger_label(&h).contains("Quick on the Agent Slider"));

    // Stop reassignment held: Send is disabled and Enter waits until slider save finishes.
    h.update(|s, _| {
        s.refuse_model_save = false;
        s.hold_slider_save = true;
    });
    if h.by_key(AGENT_SLIDER_KEY).is_none() {
        assert!(h.click(MODEL_TRIGGER_KEY));
    }
    assert!(h.by_role("list", "Stops without a model to run").is_some());
    assert!(h.click("agent-stop-reassign-spare"));
    assert!(h.by_role("heading", "Choose a model for Spare").is_some());
    let first_option = aiden_feature_models::list::row_key(
        aiden_feature_models::popover::LIST_KEY,
        &aiden_provider_prefs::model_picker_data::encode_selection("lmstudio", "local-model"),
    );
    assert!(h.click(&first_option));
    assert!(h.state().calls.iter().any(|c| matches!(c, Call::SetAgentSlider(_))));
    let appends_before = h.state().calls.iter().filter(|c| matches!(c, Call::AppendMessage(_, _))).count();
    let saves_before_reassign = h.state().calls.iter().filter(|c| matches!(c, Call::SetChatModel(..))).count();
    set_input(&mut h, "On the spare stop");
    assert!(is_disabled(&h, SEND_BTN_KEY), "Send waits for the reassignment");
    h.focus(INPUT_KEY);
    h.press("Enter");
    assert_eq!(
        h.state().calls.iter().filter(|c| matches!(c, Call::AppendMessage(_, _))).count(),
        appends_before,
        "Enter waits too"
    );

    h.update(|s, _| {
        s.hold_slider_save = false;
        let slider = s.settings.agent_slider.clone().unwrap();
        finish_slider_reassignment(s, Ok(slider));
    });
    assert_eq!(
        h.state().calls.iter().filter(|c| matches!(c, Call::SetChatModel(..))).count(),
        saves_before_reassign + 1
    );
    assert!(!is_disabled(&h, SEND_BTN_KEY));
    assert!(h.click(SEND_BTN_KEY));
    assert_eq!(h.state().calls.iter().filter(|c| matches!(c, Call::AppendMessage(_, _))).count(), appends_before + 1);
    let last_save_idx = h.state().calls.iter().rposition(|c| matches!(c, Call::SetChatModel(..))).unwrap();
    let last_append_idx = h.state().calls.iter().rposition(|c| matches!(c, Call::AppendMessage(_, _))).unwrap();
    assert!(last_save_idx < last_append_idx, "the chat moved onto the reassigned stop before the turn");
}

/// Rust regression (no TS case): `floating-chat-app.tsx` drains the next queued follow-up once
/// the reply finishes ("Drain next queued follow-up automatically once idle and without errors").
#[test]
fn a_queued_follow_up_sends_once_the_running_reply_finishes() {
    let mut h = mount(FakeQuickChatHost::new());
    set_input(&mut h, "First turn");
    assert!(h.click(SEND_BTN_KEY));
    set_input(&mut h, "Queued follow-up");
    assert!(h.click(SEND_BTN_KEY));
    assert!(all_text(&h).contains("1 follow-up queued"));
    assert_eq!(h.state().calls.iter().filter(|c| matches!(c, Call::AppendMessage(_, _))).count(), 0);

    let first_stream = h.state().state.active_stream_id.clone().expect("first reply running");
    h.update(|s, _| on_chat_done(s, &first_stream, "First answer."));

    let appended: Vec<&str> = h
        .state()
        .calls
        .iter()
        .filter_map(|c| match c {
            Call::AppendMessage(_, content) => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(appended, vec!["Queued follow-up"]);
    assert_eq!(h.state().calls.iter().filter(|c| matches!(c, Call::StartGeneration(_))).count(), 2);
    assert!(!all_text(&h).contains("follow-up queued"));
    assert!(h.by_key(STOP_BTN_KEY).is_some(), "the follow-up's reply is running");
}

/// Rust regression: `handleStop` (`floating-chat-app.tsx:836-852`) restores ONLY the first queued
/// follow-up into an empty draft, and keeps existing typed draft text untouched.
#[test]
fn stop_restores_only_the_first_queued_follow_up_and_preserves_typed_draft() {
    // Case 1: empty draft + 2 queued follow-ups -> restores ONLY the first.
    let mut h = mount(FakeQuickChatHost::new());
    set_input(&mut h, "First turn");
    assert!(h.click(SEND_BTN_KEY));
    set_input(&mut h, "Queued one");
    assert!(h.click(SEND_BTN_KEY));
    set_input(&mut h, "Queued two");
    assert!(h.click(SEND_BTN_KEY));
    assert!(all_text(&h).contains("2 follow-ups queued"));

    assert!(h.click(STOP_BTN_KEY));
    assert_eq!(h.state().state.input.text, "Queued one");
    assert!(h.state().state.queued_messages.is_empty());

    // Case 2: Stop gives way to Send while something is typed (`floating-composer.tsx:488`), so a
    // draft typed as Stop is pressed is kept.
    let mut h2 = mount(FakeQuickChatHost::new());
    set_input(&mut h2, "First turn");
    assert!(h2.click(SEND_BTN_KEY));
    set_input(&mut h2, "Queued one");
    assert!(h2.click(SEND_BTN_KEY));
    set_input(&mut h2, "Already typing");
    assert!(h2.by_key(STOP_BTN_KEY).is_none());
    h2.update(|s, _| aiden_desktop::quick_chat::state::handle_stop(s));
    assert_eq!(h2.state().state.input.text, "Already typing");
    assert!(h2.state().state.queued_messages.is_empty());
}

/// floating-composer.tsx's top row: on the starter, Expand to Aiden sits to the right of the
/// input on its row, not among the bottom row's model and send controls.
#[test]
fn the_starter_expand_button_shares_the_input_row() {
    let h = mount(FakeQuickChatHost::new());
    let [ix, iy, iw, _] = h.by_key(INPUT_KEY).expect("input").info.rect;
    let [ex, ey, _, eh] = h.by_key(EXPAND_STARTER_KEY).expect("expand").info.rect;
    let [_, sy, _, _] = h.by_key(SEND_BTN_KEY).expect("send").info.rect;
    assert!(ex >= ix + iw, "right of the input: input ends {}, expand at {ex}", ix + iw);
    assert!((ey - iy).abs() < 1.0, "top-aligned with the input: input {iy}, expand {ey}");
    assert!(ey + eh <= sy, "above the action row: expand ends {}, send at {sy}", ey + eh);
}

/// Rust-only (`floating-composer.tsx`: `generating && !text.trim() && attachments.length === 0`):
/// Stop takes Send's place while a reply runs, until there is a follow-up to queue.
#[test]
fn stop_stands_where_send_was_until_there_is_a_follow_up() {
    let mut h = mount(FakeQuickChatHost::new());
    set_input(&mut h, "Explain event loop");
    let send = h.by_key(SEND_BTN_KEY).expect("Send").info.rect;
    assert!(h.by_key(STOP_BTN_KEY).is_none(), "nothing to stop yet");
    assert!(h.click(SEND_BTN_KEY));
    let stop = h.by_key(STOP_BTN_KEY).expect("Stop");
    assert_eq!(stop.name(), Some("Stop response"));
    assert_eq!(stop.info.rect[2..], send[2..], "Stop is Send's size");
    assert!(h.by_key(SEND_BTN_KEY).is_none(), "one of the two at a time");

    set_input(&mut h, "And then?");
    assert_eq!(h.by_key(SEND_BTN_KEY).expect("Send").name(), Some("Queue follow-up"));
    assert!(h.by_key(STOP_BTN_KEY).is_none());
}

/// Rust-only: a file on the draft shows as a pill in the composer, and its X takes it off.
#[test]
fn a_file_on_the_draft_is_a_pill_with_its_own_remove_button() {
    let mut h = mount(FakeQuickChatHost::new());
    h.update(|s, _| {
        s.state.attachments = ["notes.txt", "plan.md"]
            .map(|name| aiden_desktop::quick_chat::state::QuickChatAttachment {
                id: name.to_owned(),
                name: name.to_owned(),
                mime_type: "text/plain".to_owned(),
                size: 4,
                text: Some("text".to_owned()),
                kind: "text".to_owned(),
                data: None,
            })
            .to_vec();
    });
    let send = |e: &rune::ElementInfo| e.key.as_deref().is_some_and(|k| k.ends_with(SEND_BTN_KEY));
    assert_eq!(h.elements().iter().filter(|e| send(e)).count(), 1, "the row below stays one row");
    h.settle();
    assert!(all_text(&h).contains("notes.txt"));
    let remove = h.by_role("button", "Remove notes.txt").expect("its Remove button");
    h.click_node(&remove);
    let left: Vec<_> = h.state().state.attachments.iter().map(|a| a.name.clone()).collect();
    assert_eq!(left, ["plan.md"]);
    h.settle();
    assert!(!all_text(&h).contains("notes.txt"));
}

/// Rust-only: the target menu says what each destination means and opens above its chip.
#[test]
fn the_target_menu_explains_each_destination_above_its_chip() {
    let mut h = mount(FakeQuickChatHost::new());
    assert!(h.click(TARGET_CHIP_KEY));
    let words = all_text(&h);
    for said in
        ["Hidden from sidebar until saved or attached", "Saved to Chats without a project folder", "Open folder…"]
    {
        assert!(words.contains(said), "{said}: {words}");
    }
    let menu = h.by_key(TARGET_POPOVER_KEY).expect("the menu").info.rect;
    let chip = behind_popover(&h, TARGET_CHIP_KEY).rect;
    assert!(menu[1] + menu[3] <= chip[1], "menu {menu:?} above chip {chip:?}");
    assert!((menu[0] - chip[0]).abs() < 1.0, "and at its start edge");
}

/// rust-only: a refused model goes back to the chat's own, and the window says why
/// (`toast.error(error.message)` in `floating-chat-app.tsx`).
#[test]
fn a_refused_model_goes_back_to_the_chats_own_and_the_window_says_why() {
    let mut host = FakeQuickChatHost::new();
    host.state.chat = Some(QuickChatChat {
        id: "chat-1".to_owned(),
        workspace_id: "nows-ephemeral-1".to_owned(),
        ephemeral: true,
        title: "Trains".to_owned(),
        provider_id: "lmstudio".to_owned(),
        model: "local-model".to_owned(),
        thinking_level: None,
        messages: Vec::new(),
        created_at: 10,
        updated_at: 11,
    });
    host.state.selected_model.model = "another".to_owned();
    aiden_desktop::quick_chat::state::finish_model_save(&mut host, Err("This chat is replying.".to_owned()));
    assert_eq!(host.state.selected_model.model, "local-model");
    assert_eq!(host.toasts, ["This chat is replying."]);
}
