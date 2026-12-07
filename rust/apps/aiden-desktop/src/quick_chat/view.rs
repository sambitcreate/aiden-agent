//! Floating Quick Chat Rune view (`renderer/quick-chat/floating-chat-app.tsx` +
//! `floating-composer.tsx`).
//!
//! Uses only `aiden-theme` and `aiden-ui` tokens and shared components (`Button`, `Pal`, `Type`,
//! `Motion`, `RADII`, `lucide` icons). Never invents colors, spacing, or radii.

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, ShapeExt, Type, pal::to_shadow};
use rune::{El, Key, Tx, col, el, icon, row, text, text_input};

use crate::quick_chat::state::{
    QuickChatHost, QuickChatStage, QuickChatTargetMode, QuickChatWorkspace, active_slider_stop,
    handle_attach_workspace, handle_discard, handle_expand, handle_new_chat, handle_pick_attachments,
    handle_promote_ephemeral, handle_send, handle_stop, reassign_slider_stop, select_agent_slider_stop,
    step_agent_slider, toggle_model_popover, toggle_target_popover,
};

/// Element keys matching React `data-testid` attributes.
pub const STAGE_STARTER_KEY: &str = "quick-chat-stage-starter";
pub const STARTER_BAR_KEY: &str = "quick-chat-starter-bar";
pub const STAGE_MODAL_KEY: &str = "quick-chat-stage-modal";
pub const MINI_MODAL_KEY: &str = "quick-chat-mini-modal";
pub const INPUT_KEY: &str = "quick-chat-input";
pub const TARGET_CHIP_KEY: &str = "quick-chat-target-chip";
pub const TARGET_POPOVER_KEY: &str = "quick-chat-target-popover";
pub const SEND_BTN_KEY: &str = "quick-chat-send-btn";
pub const STOP_BTN_KEY: &str = "quick-chat-stop-btn";
pub const ATTACH_BTN_KEY: &str = "quick-chat-attach-btn";
pub const EXPAND_STARTER_KEY: &str = "quick-chat-expand-starter";
pub const EXPAND_MODAL_KEY: &str = "quick-chat-expand-modal";
pub const CLOSE_BTN_KEY: &str = "quick-chat-close-btn";
pub const NEW_BTN_KEY: &str = "quick-chat-new-btn";
pub const STATUS_PILL_KEY: &str = "quick-chat-status-pill";
pub const STATUS_MENU_KEY: &str = "quick-chat-status-menu";
pub const SAVE_BTN_KEY: &str = "quick-chat-save-btn";
pub const ATTACH_WORKSPACE_BTN_KEY: &str = "quick-chat-attach-workspace-btn";
pub const DISCARD_BTN_KEY: &str = "quick-chat-discard-btn";
pub const ATTACHED_WORKSPACE_KEY: &str = "quick-chat-attached-workspace";
pub const MODEL_TRIGGER_KEY: &str = "quick-chat-model-trigger";
pub const MODEL_DIALOG_KEY: &str = "quick-chat-model-dialog";
pub const AGENT_SLIDER_KEY: &str = "quick-chat-agent-slider";
pub const ATTACH_DIALOG_KEY: &str = "quick-chat-attach-dialog";

fn target_chip_label(mode: &QuickChatTargetMode, workspaces: &[QuickChatWorkspace]) -> String {
    match mode {
        QuickChatTargetMode::Ephemeral => "Temporary".to_owned(),
        QuickChatTargetMode::NoWorkspace => "No workspace".to_owned(),
        QuickChatTargetMode::Workspace { workspace_id } => {
            workspaces.iter().find(|w| w.id == *workspace_id).map_or_else(|| "Workspace".to_owned(), |w| w.name.clone())
        }
    }
}

fn with_dialog_shadow(mut node: El, p: &Pal) -> El {
    for s in p.elevation.dialog {
        node = node.box_shadow(to_shadow(s));
    }
    node
}

fn with_popover_shadow(mut node: El, p: &Pal) -> El {
    for s in p.elevation.popover {
        node = node.box_shadow(to_shadow(s));
    }
    node
}

/// Top-level `FloatingChatApp` view.
pub fn floating_chat_view<H: QuickChatHost>(host: &H) -> El {
    let st = host.qc_state();
    let (p, t, m) = host.qc_look();
    match st.stage {
        QuickChatStage::Starter => starter_stage(host, &p, &t, m.reduced),
        QuickChatStage::Modal => modal_stage(host, &p, &t, m.reduced),
    }
}

fn starter_stage<H: QuickChatHost>(host: &H, p: &Pal, t: &Type, reduced: bool) -> El {
    let mut stage =
        col().key(STAGE_STARTER_KEY).w_full().h_full().items_center().justify_end().px(56.0).pt(40.0).pb(68.0);

    // Popovers expand upward above the starter bar.
    if let Some(popover) = target_popover(host, p, t, reduced) {
        stage = stage.child(popover);
    }
    if let Some(popover) = model_popover(host, p, t, reduced) {
        stage = stage.child(popover);
    }

    let bar = el().key(STARTER_BAR_KEY).w_full().max_w(512.0).child(floating_composer(host, true, p, t, reduced));
    stage.child(bar)
}

fn modal_stage<H: QuickChatHost>(host: &H, p: &Pal, t: &Type, reduced: bool) -> El {
    let st = host.qc_state();
    let workspaces = host.qc_workspaces();
    let chat = st.chat.as_ref();
    let active_ws = chat.and_then(|c| workspaces.iter().find(|w| w.id == c.workspace_id));
    let is_no_ws = active_ws.is_some_and(|w| w.no_workspace);
    let has_lifecycle_menu = chat.is_some_and(|c| c.ephemeral || is_no_ws);

    // Header bar (draggable region with close, centered status pill / workspace / title, new + expand)
    let close_btn = Button::new(CLOSE_BTN_KEY, "Hide Quick Chat")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::X)
        .icon_only()
        .reduced(reduced)
        .on_press(|s: &mut H, _| s.qc_hide())
        .build(p, t);

    let center_header = if let (true, Some(chat)) = (has_lifecycle_menu, chat) {
        let pill_label = if chat.ephemeral { "Temporary" } else { "Chats" };
        let aria = if chat.ephemeral { "Temporary chat options" } else { "Chats options" };
        let mut pill = el()
            .key(STATUS_PILL_KEY)
            .role("button")
            .label(aria)
            .focusable(true)
            .button_shape()
            .px(10.0)
            .py(4.0)
            .fill(if chat.ephemeral { p.status[3].surface } else { p.well })
            .hover_fill(p.list_hover)
            .focus_ring(2.0, 2.0, p.focus_ring)
            .on_press(|s: &mut H| {
                let open = s.qc_state().status_menu_open;
                s.qc_state_mut().status_menu_open = !open;
            })
            .child(
                row()
                    .items_center()
                    .gap(6.0)
                    .child(
                        icon(if chat.ephemeral { &lucide::CLOCK } else { &lucide::MESSAGE_CIRCLE }, 14.0)
                            .color(if chat.ephemeral { p.status[3].ink } else { p.text2 }),
                    )
                    .child(text(pill_label).font(t.small_strong).color(if chat.ephemeral {
                        p.status[3].ink
                    } else {
                        p.text2
                    }))
                    .child(icon(&lucide::CHEVRON_DOWN, 12.0).color(p.text3)),
            );
        if st.status_menu_open {
            pill = pill.expanded(true);
        }
        col().items_center().child(pill)
    } else if let (Some(chat), Some(ws)) = (chat, active_ws) {
        if !chat.ephemeral && !ws.no_workspace {
            row()
                .key(ATTACHED_WORKSPACE_KEY)
                .items_center()
                .gap(6.0)
                .child(icon(&lucide::FOLDER, 14.0).color(p.text2))
                .child(text(ws.name.clone()).font(t.small_strong).color(p.text2))
        } else {
            text(if chat.title.is_empty() { "Quick Chat" } else { &chat.title }).font(t.small_strong).color(p.text)
        }
    } else {
        text("Quick Chat").font(t.small_strong).color(p.text)
    };

    let new_btn = Button::new(NEW_BTN_KEY, "New quick chat")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::SQUARE_PEN)
        .icon_only()
        .reduced(reduced)
        .on_press(|s: &mut H, _| handle_new_chat(s))
        .build(p, t);

    let expand_btn = Button::new(EXPAND_MODAL_KEY, "Expand to Aiden")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::MAXIMIZE_2)
        .icon_only()
        .disabled(st.expanding || st.sending)
        .reduced(reduced)
        .on_press(|s: &mut H, _| handle_expand(s))
        .build(p, t);

    let header = row()
        .key("quick-chat-header")
        .window_drag()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(12.0)
        .py(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(close_btn)
        .child(center_header)
        .child(row().items_center().gap(4.0).child(new_btn).child(expand_btn));

    // Transcript area
    let mut transcript = col().key("quick-chat-transcript").w_full().grow(1.0).min_h(0.0).px(16.0).py(12.0).gap(12.0);
    if let Some(chat) = chat {
        for msg in &chat.messages {
            let is_user = msg.role == "user";
            let bubble = if is_user {
                el().key(format!("qc-msg-{}", msg.id))
                    .radius(RADII.card)
                    .fill(p.well)
                    .px(12.0)
                    .py(8.0)
                    .child(text(msg.content.clone()).font(t.regular).color(p.text).wrap())
            } else {
                el().key(format!("qc-msg-{}", msg.id))
                    .w_full()
                    .child(text(msg.content.clone()).font(t.regular).color(p.text).wrap())
            };
            transcript = transcript.child(bubble);
        }
    }
    if let Some(streaming) = &st.streaming_text {
        let streaming_el = if streaming.is_empty() {
            text("Thinking…").key("quick-chat-thinking").font(t.small).color(p.text2)
        } else {
            text(streaming.clone()).key("quick-chat-streaming").font(t.regular).color(p.text).wrap()
        };
        transcript = transcript.child(streaming_el);
    }
    if let Some(err) = &st.error {
        transcript = transcript.child(
            el().key("quick-chat-error")
                .radius(RADII.control)
                .fill(p.status[1].surface)
                .px(12.0)
                .py(8.0)
                .child(text(err.clone()).font(t.small).color(p.status[1].ink).wrap()),
        );
    }

    // Footer stack: queued indicator + composer
    let mut footer = col().key("quick-chat-footer").w_full().gap(8.0).px(12.0).pb(12.0).pt(8.0);
    if !st.queued_messages.is_empty() {
        let count_label = if st.queued_messages.len() == 1 {
            "1 follow-up queued".to_owned()
        } else {
            format!("{} follow-ups queued", st.queued_messages.len())
        };
        let clear_btn = Button::new("quick-chat-clear-queue", "Clear")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(reduced)
            .on_press(|s: &mut H, _| s.qc_state_mut().queued_messages.clear())
            .build(p, t);
        footer = footer.child(
            row()
                .key("quick-chat-queued-banner")
                .w_full()
                .items_center()
                .justify_between()
                .radius(RADII.control)
                .fill(p.well)
                .px(12.0)
                .py(6.0)
                .child(text(count_label).font(t.small).color(p.text2))
                .child(clear_btn),
        );
    }
    if let Some(popover) = model_popover(host, p, t, reduced) {
        footer = footer.child(popover);
    }
    footer = footer.child(floating_composer(host, false, p, t, reduced));

    let mut card = with_dialog_shadow(
        col()
            .key(MINI_MODAL_KEY)
            .role("dialog")
            .label("Aiden Quick Chat")
            .w_full()
            .max_w(460.0)
            .h_full()
            .radius(RADII.sheet)
            .fill(p.window_base)
            .child(header)
            .child(transcript)
            .child(footer),
        p,
    );

    // Status pill menu overlay
    if st.status_menu_open
        && let Some(chat) = chat
    {
        let can_attach = !st.is_generating() && (chat.ephemeral || is_no_ws);
        let mut menu_col = with_popover_shadow(
            col()
                .key(STATUS_MENU_KEY)
                .role("menu")
                .label("Quick chat options")
                .w(240.0)
                .radius(RADII.popover)
                .fill(p.popover)
                .padding(6.0)
                .gap(2.0),
            p,
        );
        menu_col = menu_col.child(
            col()
                .px(10.0)
                .py(6.0)
                .child(
                    text(if chat.title.is_empty() { "Quick Chat" } else { &chat.title })
                        .font(t.small_strong)
                        .color(p.text),
                )
                .child(
                    text(if chat.ephemeral {
                        "Hidden from sidebar until saved"
                    } else {
                        "Saved in Chats · No workspace"
                    })
                    .font(t.mini)
                    .color(p.text3),
                ),
        );
        if chat.ephemeral {
            menu_col = menu_col.child(
                Button::new(SAVE_BTN_KEY, "Save to Chats")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(st.promoting || st.sending)
                    .reduced(reduced)
                    .on_press(|s: &mut H, _| handle_promote_ephemeral(s))
                    .build(p, t),
            );
        }
        menu_col = menu_col.child(
            Button::new(ATTACH_WORKSPACE_BTN_KEY, "Attach to workspace…")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(!can_attach || st.sending)
                .reduced(reduced)
                .on_press(|s: &mut H, _| {
                    s.qc_state_mut().status_menu_open = false;
                    s.qc_state_mut().attach_dialog_open = true;
                })
                .build(p, t),
        );
        if chat.ephemeral {
            menu_col = menu_col.child(
                Button::new(DISCARD_BTN_KEY, "Discard temporary chat")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .reduced(reduced)
                    .on_press(|s: &mut H, _| handle_discard(s))
                    .build(p, t),
            );
        }
        card = card.child(menu_col);
    }

    // Attach to workspace dialog
    if st.attach_dialog_open {
        let mut ws_list = col().gap(6.0).w_full();
        for ws in workspaces.iter().filter(|w| !w.no_workspace) {
            let ws_id = ws.id.clone();
            let ws_name = ws.name.clone();
            ws_list = ws_list.child(
                Button::new(format!("quick-chat-attach-ws-{ws_id}"), ws_name)
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .reduced(reduced)
                    .on_press(move |s: &mut H, _| handle_attach_workspace(s, &ws_id))
                    .build(p, t),
            );
        }
        let attach_dlg = with_dialog_shadow(
            col()
                .key(ATTACH_DIALOG_KEY)
                .role("dialog")
                .label("Attach to workspace")
                .w(360.0)
                .radius(RADII.dialog)
                .fill(p.popover)
                .padding(16.0)
                .gap(12.0)
                .child(text("Attach to workspace").font(t.heading2).color(p.text))
                .child(ws_list)
                .child(
                    Button::new("quick-chat-attach-cancel", "Cancel")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .reduced(reduced)
                        .on_press(|s: &mut H, _| s.qc_state_mut().attach_dialog_open = false)
                        .build(p, t),
                ),
            p,
        );
        card = card.child(attach_dlg);
    }

    col().key(STAGE_MODAL_KEY).w_full().h_full().items_center().justify_end().px(56.0).pt(40.0).pb(68.0).child(card)
}

fn floating_composer<H: QuickChatHost>(host: &H, is_starter: bool, p: &Pal, t: &Type, reduced: bool) -> El {
    let st = host.qc_state();
    let workspaces = host.qc_workspaces();
    let providers = host.qc_providers();
    let settings = host.qc_settings();

    let mut shell = with_dialog_shadow(
        col()
            .key(if is_starter { "quick-chat-composer-starter" } else { "quick-chat-composer-modal" })
            .w_full()
            .radius(RADII.composer)
            .fill(p.popover)
            .px(16.0)
            .py(12.0)
            .gap(8.0),
        p,
    );

    // Attachment chips
    if !st.attachments.is_empty() {
        let mut chips = row().key("quick-chat-attachments").w_full().gap(6.0);
        for att in &st.attachments {
            chips = chips.child(
                row()
                    .key(format!("quick-chat-att-{}", att.id))
                    .items_center()
                    .gap(4.0)
                    .radius(RADII.control)
                    .fill(p.well)
                    .px(8.0)
                    .py(4.0)
                    .child(icon(&lucide::FILE_TEXT, 12.0).color(p.text2))
                    .child(text(att.name.clone()).font(t.small).color(p.text)),
            );
        }
        shell = shell.child(chips);
    }

    // Composer text input
    let placeholder = if is_starter { "Ask Aiden anything…" } else { "Message Aiden…" };
    let mut input = text_input(&st.input, t.regular)
        .key(INPUT_KEY)
        .label(placeholder)
        .placeholder(placeholder, p.text3)
        .color(p.text)
        .w_full()
        .on_edit(|s: &mut H| &mut s.qc_state_mut().input);
    if st.input_focused {
        input = input.autofocus();
    }
    let input = input.on_key_preview(|s: &mut H, ev: &rune::KeyEvent, _tx: &mut Tx| {
        if ev.key == Key::Enter && !ev.mods.shift {
            handle_send(s);
            return true;
        }
        if ev.key == Key::Escape {
            if s.qc_state().model_popover_open {
                toggle_model_popover(s);
            } else if s.qc_state().target_popover_open {
                toggle_target_popover(s);
            } else {
                s.qc_hide();
            }
            return true;
        }
        false
    });
    shell = shell.child(input);

    // Bottom toolbar row: [+] [target chip (starter only)] [model/slider trigger] ... [expand (starter only)] [send/stop]
    let attach_btn = Button::new(ATTACH_BTN_KEY, "Attach files")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::PLUS)
        .icon_only()
        .reduced(reduced)
        .on_press(|s: &mut H, tx| handle_pick_attachments(s, tx))
        .build(p, t);

    let mut left_controls = row().items_center().gap(6.0).child(attach_btn);

    if is_starter {
        let chip_text = target_chip_label(&st.target_mode, &workspaces);
        let chip = el()
            .key(TARGET_CHIP_KEY)
            .role("button")
            .label(chip_text.clone())
            .focusable(true)
            .button_shape()
            .px(10.0)
            .py(4.0)
            .fill(p.well)
            .hover_fill(p.list_hover)
            .focus_ring(2.0, 2.0, p.focus_ring)
            .on_press(|s: &mut H| toggle_target_popover(s))
            .child(
                row()
                    .items_center()
                    .gap(4.0)
                    .child(text(chip_text).font(t.small).color(p.text))
                    .child(icon(&lucide::CHEVRON_DOWN, 12.0).color(p.text3)),
            );
        left_controls = left_controls.child(chip);
    }

    // Model / Agent Slider trigger
    let has_usable_model = providers.iter().any(|pr| pr.is_usable());
    let model_disabled = !has_usable_model || st.sending;
    let model_label = if let Some(slider) = &settings.agent_slider {
        let stop_label = active_slider_stop(slider, &st.selected_model)
            .map_or_else(|| "Agent Slider".to_owned(), |(_, stop)| stop.label);
        format!("{stop_label} on the Agent Slider")
    } else if !st.selected_model.model.is_empty() {
        format!("Selected model: {}", st.selected_model.model)
    } else {
        "Selected model: None".to_owned()
    };
    let model_btn = Button::new(MODEL_TRIGGER_KEY, model_label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .disabled(model_disabled)
        .reduced(reduced)
        .on_press(|s: &mut H, _| toggle_model_popover(s))
        .build(p, t);
    left_controls = left_controls.child(model_btn);

    let mut right_controls = row().items_center().gap(6.0);
    if is_starter {
        let expand_btn = Button::new(EXPAND_STARTER_KEY, "Expand to Aiden")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::MAXIMIZE_2)
            .icon_only()
            .disabled(st.expanding || st.sending)
            .reduced(reduced)
            .on_press(|s: &mut H, _| handle_expand(s))
            .build(p, t);
        right_controls = right_controls.child(expand_btn);
    }

    if st.is_generating() {
        let stop_btn = Button::new(STOP_BTN_KEY, "Stop generating")
            .variant(Variant::Muted)
            .size(Size::Small)
            .icon(&lucide::SQUARE)
            .icon_only()
            .reduced(reduced)
            .on_press(|s: &mut H, _| handle_stop(s))
            .build(p, t);
        right_controls = right_controls.child(stop_btn);
    }

    let send_btn = Button::new(SEND_BTN_KEY, if st.is_generating() { "Queue message" } else { "Send message" })
        .variant(Variant::Filled)
        .size(Size::Small)
        .icon(&lucide::ARROW_UP)
        .icon_only()
        .disabled(!st.can_send())
        .reduced(reduced)
        .on_press(|s: &mut H, _| handle_send(s))
        .build(p, t);
    right_controls = right_controls.child(send_btn);

    let toolbar = row().w_full().items_center().justify_between().gap(8.0).child(left_controls).child(right_controls);

    shell.child(toolbar)
}

fn target_popover<H: QuickChatHost>(host: &H, p: &Pal, t: &Type, reduced: bool) -> Option<El> {
    if !host.qc_state().target_popover_open {
        return None;
    }
    let workspaces = host.qc_workspaces();
    let mut pop = with_popover_shadow(
        col()
            .key(TARGET_POPOVER_KEY)
            .role("menu")
            .label("Quick chat destination")
            .w(260.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .padding(8.0)
            .gap(4.0)
            .mb(8.0),
        p,
    );
    pop = pop
        .child(
            Button::new("qc-target-ephemeral", "Temporary")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .reduced(reduced)
                .on_press(|s: &mut H, _| {
                    s.qc_state_mut().target_mode_touched = true;
                    s.qc_state_mut().target_mode = QuickChatTargetMode::Ephemeral;
                    toggle_target_popover(s);
                })
                .build(p, t),
        )
        .child(
            Button::new("qc-target-no-workspace", "No workspace")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .reduced(reduced)
                .on_press(|s: &mut H, _| {
                    s.qc_state_mut().target_mode_touched = true;
                    s.qc_state_mut().target_mode = QuickChatTargetMode::NoWorkspace;
                    toggle_target_popover(s);
                })
                .build(p, t),
        );
    for ws in workspaces.iter().filter(|w| !w.no_workspace) {
        let ws_id = ws.id.clone();
        let ws_name = ws.name.clone();
        pop = pop.child(
            Button::new(format!("qc-target-ws-{ws_id}"), ws_name)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .reduced(reduced)
                .on_press(move |s: &mut H, _| {
                    s.qc_state_mut().target_mode_touched = true;
                    s.qc_state_mut().target_mode = QuickChatTargetMode::Workspace { workspace_id: ws_id.clone() };
                    toggle_target_popover(s);
                })
                .build(p, t),
        );
    }
    Some(pop)
}

fn model_popover<H: QuickChatHost>(host: &H, p: &Pal, t: &Type, reduced: bool) -> Option<El> {
    let st = host.qc_state();
    if !st.model_popover_open {
        return None;
    }
    let settings = host.qc_settings();
    let providers = host.qc_providers();

    let mut dlg = with_popover_shadow(
        col()
            .key(MODEL_DIALOG_KEY)
            .role("dialog")
            .label("Choose agent")
            .w(320.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .padding(12.0)
            .gap(8.0)
            .mb(8.0),
        p,
    );

    if let Some(slider) = &settings.agent_slider {
        if let Some(stop_id) = &st.reassign_stop_id {
            let stop_label =
                slider.stops.iter().find(|s| s.id == *stop_id).map_or_else(|| stop_id.clone(), |s| s.label.clone());
            dlg = dlg.child(
                text(format!("Choose a model for {stop_label}"))
                    .role("heading")
                    .level(3)
                    .font(t.small_strong)
                    .color(p.text),
            );
            for prov in providers.iter().filter(|pr| pr.is_usable()) {
                for model in &prov.models {
                    let sid = stop_id.clone();
                    let pid = prov.id.clone();
                    let mid = model.clone();
                    dlg = dlg.child(
                        el().key(format!("qc-reassign-opt-{pid}-{mid}"))
                            .role("option")
                            .label(mid.clone())
                            .focusable(true)
                            .radius(RADII.control)
                            .px(10.0)
                            .py(6.0)
                            .hover_fill(p.list_hover)
                            .focus_ring(2.0, 2.0, p.focus_ring)
                            .on_press(move |s: &mut H| {
                                reassign_slider_stop(s, &sid, pid.clone(), mid.clone());
                            })
                            .child(text(model.clone()).font(t.small).color(p.text)),
                    );
                }
            }
        } else {
            let slider_el = el()
                .key(AGENT_SLIDER_KEY)
                .role("slider")
                .label("Agent Slider")
                .focusable(true)
                .radius(RADII.control)
                .fill(p.well)
                .px(10.0)
                .py(8.0)
                .focus_ring(2.0, 2.0, p.focus_ring)
                .on_key(|s: &mut H, ev: &rune::KeyEvent, _tx: &mut Tx| match ev.key {
                    Key::Left => {
                        step_agent_slider(s, -1);
                        true
                    }
                    Key::Right => {
                        step_agent_slider(s, 1);
                        true
                    }
                    Key::Escape => {
                        s.qc_state_mut().model_popover_open = false;
                        s.qc_state_mut().reassign_stop_id = None;
                        true
                    }
                    _ => false,
                })
                .child(text("Agent Slider").font(t.small_strong).color(p.text));
            dlg = dlg.child(slider_el);

            let unassigned: Vec<_> =
                slider.stops.iter().filter(|s| s.provider_id.is_none() || s.model.is_none()).collect();
            if !unassigned.is_empty() {
                let mut fixes =
                    col().key("qc-unassigned-stops").role("list").label("Stops without a model to run").gap(4.0);
                for stop in unassigned {
                    let sid = stop.id.clone();
                    let label = stop.label.clone();
                    fixes = fixes.child(
                        Button::new(format!("qc-fix-stop-{sid}"), label)
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .reduced(reduced)
                            .on_press(move |s: &mut H, _| {
                                s.qc_state_mut().reassign_stop_id = Some(sid.clone());
                            })
                            .build(p, t),
                    );
                }
                dlg = dlg.child(fixes);
            }
        }
    } else {
        for prov in providers.iter().filter(|pr| pr.is_usable()) {
            for model in &prov.models {
                let pid = prov.id.clone();
                let mid = model.clone();
                dlg = dlg.child(
                    Button::new(format!("qc-model-{pid}-{mid}"), mid.clone())
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .reduced(reduced)
                        .on_press(move |s: &mut H, _| {
                            select_agent_slider_stop(s, pid.clone(), mid.clone(), None);
                            toggle_model_popover(s);
                        })
                        .build(p, t),
                );
            }
        }
    }

    Some(dlg)
}
