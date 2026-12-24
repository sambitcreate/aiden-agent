//! Floating Quick Chat Rune view (`renderer/quick-chat/floating-chat-app.tsx` +
//! `floating-composer.tsx`).
//!
//! Uses only `aiden-theme` and `aiden-ui` tokens and shared components (`Button`, `Pal`, `Type`,
//! `Motion`, `RADII`, `lucide` icons). Never invents colors, spacing, or radii.

use aiden_icons::lucide;
use aiden_shell_core::quick_chat::QUICK_CHAT_COMPACT_STAGE_SIZES_STARTER;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, ShapeExt, Type, pal::to_shadow};
use rune::{El, Key, Tx, col, el, icon, row, text, text_input};

use aiden_feature_approvals::ApprovalsHost;
use aiden_feature_models::ModelsHost;

use crate::quick_chat::state::{
    QuickChatHost, QuickChatStage, QuickChatTargetMode, QuickChatWorkspace, handle_attach_workspace, handle_discard,
    handle_expand, handle_new_chat, handle_pick_attachments, handle_promote_ephemeral, handle_send, handle_stop,
    toggle_target_popover,
};

/// Element keys matching React `data-testid` attributes.
pub const STAGE_STARTER_KEY: &str = "quick-chat-stage-starter";
pub const STARTER_BAR_KEY: &str = "quick-chat-starter-bar";
/// The starter bar's card.
pub const STARTER_CARD_KEY: &str = "quick-chat-composer-starter";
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
/// The shared `AgentModelPopover`'s trigger, dialog and slider thumb.
pub const MODEL_TRIGGER_KEY: &str = aiden_feature_models::popover::TRIGGER_KEY;
pub const MODEL_DIALOG_KEY: &str = aiden_feature_models::popover::POPOVER_KEY;
pub const AGENT_SLIDER_KEY: &str = aiden_feature_models::popover::THUMB_KEY;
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

/// The transparent stage around the card. It leaves a gutter for the card's shadow, except on the
/// compact stage, where the compositor frames the window and would frame the gutter too.
fn stage(key: &'static str, compact: bool) -> El {
    let stage = col().key(key).w_full().h_full().items_center().justify_end();
    if compact { stage } else { stage.px(56.0).pt(40.0).pb(68.0) }
}

/// The card's corners and shadow: the compositor draws both on the compact stage.
fn card_frame(card: El, compact: bool, radius: f32, p: &Pal) -> El {
    if compact { card } else { with_dialog_shadow(card.radius(radius), p) }
}

/// Top-level `FloatingChatApp` view.
pub fn floating_chat_view<H: QuickChatHost + ModelsHost + ApprovalsHost>(host: &H) -> El {
    let st = host.qc_state();
    let (p, t, m) = host.qc_look();
    match st.stage {
        QuickChatStage::Starter => starter_stage(host, &p, &t, m.reduced),
        QuickChatStage::Modal => modal_stage(host, &p, &t, m.reduced),
    }
}

fn starter_stage<H: QuickChatHost + ModelsHost>(host: &H, p: &Pal, t: &Type, reduced: bool) -> El {
    let compact = host.qc_compact_stage();
    let mut stage = stage(STAGE_STARTER_KEY, compact);

    // Popovers expand upward above the starter bar.
    if let Some(popover) = target_popover(host, p, t, reduced) {
        stage = stage.child(popover);
    }

    let mut bar = el().key(STARTER_BAR_KEY).w_full().child(floating_composer(host, true, p, t, reduced));
    bar = if compact { bar.h(QUICK_CHAT_COMPACT_STAGE_SIZES_STARTER.height as f32) } else { bar.max_w(512.0) };
    stage.child(bar)
}

fn modal_stage<H: QuickChatHost + ModelsHost + ApprovalsHost>(host: &H, p: &Pal, t: &Type, reduced: bool) -> El {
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

    // Footer stack: priority-ordered detached `BannerStack` (status queued banner -> attention
    // approval card), then the floating composer.
    use aiden_ui::components::banner_stack::{
        BannerGroup, BannerSlot, BannerStack, BannerSurface, BannerTone, ComposerBanner,
    };
    let mut footer = col().key("quick-chat-footer").w_full().gap(8.0).px(12.0).pb(12.0).pt(8.0);
    let mut stack = BannerStack::new("quick-chat-banner-stack").layout(BannerSurface::Detached).reduced_motion(reduced);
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
        stack = stack.slot(BannerSlot::banner(
            BannerGroup::Status,
            ComposerBanner::new("quick-chat-queued-banner")
                .tone(BannerTone::Neutral)
                .body(text(count_label).font(t.small).color(p.text2))
                .actions(clear_btn),
        ));
    }
    if host.approvals().pending.is_some() {
        stack = stack.slot(BannerSlot::custom(
            "quick-chat-approval",
            BannerGroup::Attention,
            aiden_feature_approvals::view_with(host, p, t),
        ));
    }
    if let Some(banners) = stack.build(p, t) {
        footer = footer.child(banners);
    }
    footer = footer.child(floating_composer(host, false, p, t, reduced));

    let compact = host.qc_compact_stage();
    let mut card = card_frame(
        col()
            .key(MINI_MODAL_KEY)
            .role("dialog")
            .label("Aiden Quick Chat")
            .w_full()
            .max_w(460.0)
            .h_full()
            .fill(p.window_base)
            .child(header)
            .child(transcript)
            .child(footer),
        compact,
        RADII.sheet,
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

    stage(STAGE_MODAL_KEY, compact).child(card)
}

fn floating_composer<H: QuickChatHost + ModelsHost>(
    host: &H,
    is_starter: bool,
    p: &Pal,
    t: &Type,
    reduced: bool,
) -> El {
    let st = host.qc_state();
    let workspaces = host.qc_workspaces();

    // Only the starter card is the window; the modal's composer keeps its own shape.
    let compact = is_starter && host.qc_compact_stage();
    let mut shell = card_frame(
        col()
            .key(if is_starter { STARTER_CARD_KEY } else { "quick-chat-composer-modal" })
            .w_full()
            .fill(p.popover)
            .px(16.0)
            .py(12.0)
            .gap(8.0),
        compact,
        RADII.composer,
        p,
    );
    if compact {
        shell = shell.h_full();
    }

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
    let input = input.on_key_preview(|s: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
        if ev.key == Key::Enter && !ev.mods.shift {
            handle_send(s);
            return true;
        }
        if ev.key == Key::Escape {
            if s.qc_state().model_popover_open() {
                aiden_feature_models::popover::set_popover_open(s, false, tx);
            } else if s.qc_state().target_popover_open {
                toggle_target_popover(s);
            } else {
                s.qc_hide();
            }
            return true;
        }
        false
    });
    // floating-composer.tsx's top row: the textarea, then (starter only) Expand to Aiden.
    let mut input_row =
        row().key("quick-chat-input-row").w_full().items_start().gap(8.0).child(input.grow(1.0).min_w(0.0));
    if is_starter {
        input_row = input_row.child(
            Button::new(EXPAND_STARTER_KEY, "Expand to Aiden")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::MAXIMIZE_2)
                .icon_only()
                .reduced(reduced)
                .on_press(|s: &mut H, _| handle_expand(s))
                .build(p, t),
        );
    }
    if compact {
        input_row = input_row.min_h(0.0).grow(1.0);
    }
    shell = shell.child(input_row);

    // Bottom toolbar row: [+] [target chip (starter only)] ... [model trigger] [expand (starter only)] [send/stop]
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

    // `AgentModelPopover` (`showDetails={false}`): the main window's trigger, Agent Slider,
    // Other models and stop reassignment, over Quick Chat's own pick.
    let look = aiden_feature_models::Look { p: *p, t: *t, m: aiden_ui::Motion::new(reduced) };
    // It leads the right-hand group (`justify-end`), so the popover's end edge meets it.
    let model_btn = aiden_feature_models::popover::agent_model_popover(host, &look);
    let mut right_controls = row().items_center().justify_end().gap(6.0).min_w(0.0).child(model_btn);

    if st.is_generating() {
        let stop_ink = aiden_ui::components::button::look(p, Variant::Muted, false).ink;
        let stop_btn = Button::new(STOP_BTN_KEY, "Stop generating")
            .variant(Variant::Muted)
            .size(Size::Small)
            .icon_only()
            .reduced(reduced)
            .on_press(|s: &mut H, _| handle_stop(s))
            .build(p, t)
            .child(el().w(10.0).h(10.0).radius(4.0 / 3.0).fill(stop_ink).a11y_hidden());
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

fn target_popover<H: QuickChatHost + ModelsHost>(host: &H, p: &Pal, t: &Type, reduced: bool) -> Option<El> {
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
