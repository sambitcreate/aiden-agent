//! Floating Quick Chat Rune view (`renderer/quick-chat/floating-chat-app.tsx` +
//! `floating-composer.tsx`).
//!
//! Uses only `aiden-theme` and `aiden-ui` tokens and shared components (`Button`, `Pal`, `Type`,
//! `Motion`, `RADII`, `lucide` icons). Never invents colors, spacing, or radii.

use aiden_icons::lucide;
use aiden_kernel::composer_keys::{ComposerKeyAction, ComposerPress, insert_newline};
use aiden_shell_core::quick_chat::QUICK_CHAT_COMPACT_STAGE_SIZES_STARTER;
use aiden_theme::generated::RADII;
use aiden_ui::activity_mark::{ActivityMark, MarkProps, view as activity_mark};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, scrolling_field};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, MenuTone, menu, menu_trigger};
use aiden_ui::shape::ShapeExt;
use aiden_ui::{Motion, Pal, Type, pal::Tone, pal::to_shadow};
use rune::{Align, El, Key, ScrollSpec, Side, Tx, col, el, icon, row, text, text_input};

use aiden_feature_approvals::ApprovalsHost;
use aiden_feature_models::ModelsHost;

use crate::attach_workspace::{AttachableWorkspace, Destinations, FilesQuestion, destination_dialog, files_dialog};
use crate::quick_chat::state::{
    FolderUse, QuickChatAttachment, QuickChatChat, QuickChatHost, QuickChatStage, QuickChatTargetMode,
    QuickChatVoiceStage, QuickChatWorkspace, commit_attach, handle_attach_workspace, handle_discard, handle_expand,
    handle_new_chat, handle_pick_attachments, handle_promote_ephemeral, handle_send, handle_stop, open_attach_dialog,
    remove_attachment, toggle_target_popover,
};

/// Element keys matching React `data-testid` attributes.
pub const STAGE_STARTER_KEY: &str = "quick-chat-stage-starter";
pub const STARTER_BAR_KEY: &str = "quick-chat-starter-bar";
/// The starter bar's card.
pub const STARTER_CARD_KEY: &str = "quick-chat-composer-starter";
pub const STAGE_MODAL_KEY: &str = "quick-chat-stage-modal";
pub const MINI_MODAL_KEY: &str = "quick-chat-mini-modal";
pub const INPUT_KEY: &str = "quick-chat-input";
/// The composer while files hang over it.
pub const DRAG_TINT_KEY: &str = "quick-chat-drag-tint";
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
/// The attach dialog's filter field.
pub const ATTACH_FILTER_KEY: &str = "quick-chat-attach-filter";
/// The composer's mic.
pub const VOICE_BTN_KEY: &str = "quick-chat-voice-btn";
/// What the attach dialog's keys start with.
const ATTACH_KEY: &str = "quick-chat-attach";
/// What the target menu's rows start with.
const TARGET_ROW_KEY: &str = "qc-target";
/// What the status menu's rows start with; the ids below complete [`SAVE_BTN_KEY`] and its two
/// neighbours.
const STATUS_ROW_KEY: &str = "quick-chat";
const SAVE_ROW: &str = "save-btn";
const ATTACH_ROW: &str = "attach-workspace-btn";
const DISCARD_ROW: &str = "discard-btn";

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

/// The transparent stage around the card. It leaves a gutter for the card's shadow, except on the
/// compact stage, where the compositor frames the window and would frame the gutter too.
fn stage(key: &'static str, compact: bool) -> El {
    let stage = col().key(key).w_full().h_full().items_center().justify_end();
    if compact { stage } else { stage.px(56.0).pt(40.0).pb(68.0) }
}

/// The card's corners and shadow: the compositor draws both on the compact stage.
fn card_frame(card: El, compact: bool, shape: impl FnOnce(El) -> El, p: &Pal) -> El {
    if compact { card } else { with_dialog_shadow(shape(card), p) }
}

/// Top-level `FloatingChatApp` view. `transcript` draws the conversation (`MessageList compact`)
/// and `question` is the agent's open question; the window brings both.
pub fn floating_chat_view<H: QuickChatHost + ModelsHost + ApprovalsHost>(
    host: &H,
    transcript: impl FnOnce() -> El,
    question: Option<El>,
) -> El {
    let (p, t, m) = host.qc_look();
    match host.qc_state().stage {
        QuickChatStage::Starter => starter_stage(host, &p, &t, &m),
        QuickChatStage::Modal => modal_stage(host, transcript(), question, &p, &t, &m),
    }
}

fn starter_stage<H: QuickChatHost + ModelsHost>(host: &H, p: &Pal, t: &Type, m: &Motion) -> El {
    let compact = host.qc_compact_stage();
    let mut bar = el().key(STARTER_BAR_KEY).w_full().child(floating_composer(host, true, p, t, m));
    bar = if compact { bar.h(QUICK_CHAT_COMPACT_STAGE_SIZES_STARTER.height as f32) } else { bar.max_w(512.0) };
    let stage = stage(STAGE_STARTER_KEY, compact).child(bar);
    match target_menu(host, p, t, m) {
        Some(menu) => stage.child(menu),
        None => stage,
    }
}

/// The header's icon buttons: `transparent small`, secondary ink until hovered.
fn header_button<H: QuickChatHost>(
    key: &'static str,
    label: &'static str,
    glyph: &'static rune::Icon,
    size: f32,
    reduced: bool,
    p: &Pal,
) -> Button<H> {
    Button::new(key, label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
        .icon_size(size)
        .tint(p.text2)
        .hover_tint(p.text)
        .reduced(reduced)
}

/// The pill in the header's middle: a temporary chat's in the warning colours, a saved one's muted.
fn status_pill<H: QuickChatHost>(chat: &QuickChatChat, open: bool, reduced: bool, p: &Pal, t: &Type) -> El {
    let (label, name, glyph) = if chat.ephemeral {
        ("Temporary", "Temporary chat options", &lucide::CLOCK)
    } else {
        ("Chats", "Chats options", &lucide::MESSAGE_CIRCLE)
    };
    let warning = p.status(Tone::Warning);
    let ink = if chat.ephemeral { warning.ink } else { p.text2 };
    let content = row()
        .items_center()
        .gap(6.0)
        .child(icon(glyph, 14.0).color(ink))
        .child(text(label).font(t.regular).color(ink).nowrap())
        .child(icon(&lucide::CHEVRON_DOWN, 12.0).color(ink).opacity(0.7));
    let pill = Button::new(STATUS_PILL_KEY, label)
        .variant(if chat.ephemeral { Variant::Transparent } else { Variant::Muted })
        .size(Size::Small)
        .aria_label(name)
        .content(content)
        .padding(10.0)
        .reduced(reduced)
        .on_press(|s: &mut H, _| {
            let st = s.qc_state_mut();
            st.menu_row = None;
            st.status_menu_open = !st.status_menu_open;
        })
        .build(p, t)
        .max_w(190.0);
    let pill = if chat.ephemeral { pill.fill(warning.surface).hover_fill(warning.surface) } else { pill };
    menu_trigger(pill, open)
}

fn status_menu<H: QuickChatHost>(chat: &QuickChatChat, host: &H, p: &Pal, t: &Type, m: &Motion) -> El {
    let st = host.qc_state();
    let title = if chat.title.is_empty() { "Quick Chat" } else { &chat.title };
    let note = if chat.ephemeral { "Hidden from sidebar until saved" } else { "Saved in Chats \u{b7} No workspace" };
    let mut entries = vec![MenuEntry::Heading { title: title.to_owned(), note: note.to_owned() }, MenuEntry::Separator];
    if chat.ephemeral {
        entries.push(
            MenuItem::new(SAVE_ROW, "Save to Chats")
                .icon(&lucide::BOOKMARK)
                .disabled(st.promoting || st.sending)
                .into(),
        );
    }
    entries.push(
        MenuItem::new(ATTACH_ROW, "Attach to workspace…")
            .icon(&lucide::FOLDER_PLUS)
            .disabled(st.is_generating() || st.sending)
            .into(),
    );
    if chat.ephemeral {
        entries.push(MenuEntry::Separator);
        entries.push(
            MenuItem::new(DISCARD_ROW, "Discard temporary chat")
                .icon(&lucide::TRASH_2)
                .tone(MenuTone::StatusRed)
                .into(),
        );
    }
    menu(
        STATUS_ROW_KEY,
        STATUS_PILL_KEY,
        &entries,
        st.menu_row,
        MenuHandlers {
            select: std::rc::Rc::new(|s: &mut H, id: &str, tx: &mut Tx| {
                s.qc_state_mut().status_menu_open = false;
                match id {
                    SAVE_ROW => handle_promote_ephemeral(s),
                    ATTACH_ROW => open_attach_dialog(s, tx),
                    DISCARD_ROW => handle_discard(s),
                    _ => {}
                }
            }),
            highlight: std::rc::Rc::new(|s: &mut H, row| s.qc_state_mut().menu_row = row),
            dismiss: Box::new(|s: &mut H, _| s.qc_state_mut().status_menu_open = false),
        },
        m,
        p,
        t,
    )
    .anchored(STATUS_PILL_KEY, Side::Bottom, Align::Center, 8.0)
    .key(STATUS_MENU_KEY)
    .label("Quick chat options")
    .w(240.0)
}

/// `AttachWorkspaceDialog`, over the window's card.
fn attach_dialog<H: QuickChatHost>(host: &H, look: &(Pal, Type, Motion)) -> El {
    let attach = &host.qc_state().attach;
    let close = |s: &mut H| s.qc_state_mut().attach_dialog_open = false;
    if let Some((target, files)) = &attach.files {
        return files_dialog(
            FilesQuestion {
                key: ATTACH_KEY,
                target,
                files,
                error: attach.error.as_deref(),
                commit: |s: &mut H, target, action| commit_attach(s, &target.id, Some(action)),
                back: |s| {
                    s.qc_state_mut().attach.files = None;
                    s.qc_state_mut().attach.error = None;
                },
                close,
                viewport: host.qc_viewport(),
            },
            look,
        );
    }
    let targets = host
        .qc_workspaces()
        .into_iter()
        .filter(|w| !w.no_workspace)
        .map(|w| AttachableWorkspace { id: w.id, name: w.name, folder: w.folder_path })
        .collect();
    destination_dialog(
        Destinations {
            key: ATTACH_KEY,
            targets,
            query: &attach.query,
            query_mut: |s: &mut H| &mut s.qc_state_mut().attach.query,
            query_focus: Focus {
                focused: attach.query_focused,
                set: |s: &mut H, on| s.qc_state_mut().attach.query_focused = on,
            },
            error: attach.error.as_deref(),
            pick: |s, target| handle_attach_workspace(s, &target),
            no_workspace: None,
            open_folder: |s, tx| s.qc_open_folder(FolderUse::Attach, tx),
            close,
            viewport: host.qc_viewport(),
        },
        look,
    )
}

fn modal_header<H: QuickChatHost>(host: &H, reduced: bool, p: &Pal, t: &Type) -> El {
    let st = host.qc_state();
    let workspaces = host.qc_workspaces();
    let chat = st.chat.as_ref();
    let workspace = chat.and_then(|c| workspaces.iter().find(|w| w.id == c.workspace_id));
    let title = |words: &str| text(words.to_owned()).font(t.small_strong).color(p.text).nowrap().truncate();
    let middle = match (chat, workspace) {
        (Some(chat), _) if has_lifecycle_menu(chat, workspace) => {
            status_pill::<H>(chat, st.status_menu_open, reduced, p, t)
        }
        (Some(_), Some(workspace)) => row()
            .key(ATTACHED_WORKSPACE_KEY)
            .max_w_full()
            .items_center()
            .gap(6.0)
            .child(icon(&lucide::FOLDER, 14.0).color(p.text2))
            .child(
                text(workspace.name.clone())
                    .font(t.small_strong)
                    .color(p.text2)
                    .min_w(0.0)
                    .shrink()
                    .nowrap()
                    .truncate(),
            ),
        (Some(chat), None) if !chat.title.is_empty() => title(&chat.title),
        _ => title("Quick Chat"),
    };
    row()
        .key("quick-chat-header")
        .window_drag()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(12.0)
        .py(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(
            header_button::<H>(CLOSE_BTN_KEY, "Hide Quick Chat", &lucide::X, 16.0, reduced, p)
                .on_press(|s: &mut H, _| s.qc_hide())
                .build(p, t),
        )
        .child(row().min_w(0.0).grow(1.0).shrink().items_center().justify_center().child(middle))
        .child(
            row()
                .items_center()
                .gap(4.0)
                .child(
                    header_button::<H>(NEW_BTN_KEY, "New quick chat", &lucide::SQUARE_PEN, 14.0, reduced, p)
                        .on_press(|s: &mut H, _| handle_new_chat(s))
                        .build(p, t),
                )
                .child(
                    header_button::<H>(EXPAND_MODAL_KEY, "Expand to Aiden", &lucide::MAXIMIZE_2, 14.0, reduced, p)
                        .disabled(st.expanding || st.sending)
                        .on_press(|s: &mut H, _| handle_expand(s))
                        .build(p, t),
                ),
        )
}

/// A temporary chat, or one saved without a workspace, can still be saved, attached or discarded.
fn has_lifecycle_menu(chat: &QuickChatChat, workspace: Option<&QuickChatWorkspace>) -> bool {
    chat.ephemeral || workspace.is_some_and(|w| w.no_workspace)
}

fn modal_stage<H: QuickChatHost + ModelsHost + ApprovalsHost>(
    host: &H,
    transcript: El,
    question: Option<El>,
    p: &Pal,
    t: &Type,
    m: &Motion,
) -> El {
    let st = host.qc_state();
    let reduced = m.reduced;

    // Footer stack: priority-ordered detached `BannerStack` (status queued banner -> attention
    // approval card and question), then the floating composer.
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
    if let Some(question) = question {
        stack = stack.slot(BannerSlot::custom("quick-chat-questionnaire", BannerGroup::Attention, question));
    }
    if let Some(banners) = stack.build(p, t) {
        footer = footer.child(banners);
    }
    footer = footer.child(floating_composer(host, false, p, t, m));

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
            .child(modal_header(host, reduced, p, t))
            .child(transcript)
            .child(footer),
        compact,
        |card| card.radius(RADII.sheet),
        p,
    );
    if st.status_menu_open
        && let Some(chat) = &st.chat
    {
        card = card.child(status_menu(chat, host, p, t, m));
    }
    let stage = stage(STAGE_MODAL_KEY, compact).child(card);
    if st.attach_dialog_open { stage.child(attach_dialog(host, &(*p, *t, *m))) } else { stage }
}

/// A file or picture on the next message, with its Remove button.
fn attachment_pill<H: QuickChatHost>(attachment: &QuickChatAttachment, reduced: bool, p: &Pal, t: &Type) -> El {
    let id = attachment.id.clone();
    row()
        .key(format!("quick-chat-att-{}", attachment.id))
        .max_w(180.0)
        .items_center()
        .gap(6.0)
        .radius(RADII.control)
        .fill(p.control)
        .pl(8.0)
        .pr(4.0)
        .py(2.0)
        .child(icon(if attachment.kind == "image" { &lucide::IMAGE } else { &lucide::FILE_TEXT }, 14.0).color(p.text2))
        .child(
            text(attachment.name.clone())
                .font(t.small)
                .color(p.text)
                .min_w(0.0)
                .shrink()
                .nowrap()
                .truncate()
                .help(attachment.name.clone()),
        )
        .child(
            Button::new(format!("quick-chat-att-remove-{}", attachment.id), format!("Remove {}", attachment.name))
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::X)
                .icon_only()
                .icon_size(12.0)
                .tint(p.text3)
                .hover_tint(p.text)
                .reduced(reduced)
                .on_press(move |s: &mut H, _| remove_attachment(s, &id))
                .build(p, t)
                .w(24.0)
                .h(24.0),
        )
}

fn floating_composer<H: QuickChatHost + ModelsHost>(host: &H, is_starter: bool, p: &Pal, t: &Type, m: &Motion) -> El {
    let st = host.qc_state();
    let reduced = m.reduced;

    // Only the starter card is the window; the modal's composer keeps its own shape.
    let compact = is_starter && host.qc_compact_stage();
    let card = col()
        .key(if is_starter { STARTER_CARD_KEY } else { "quick-chat-composer-modal" })
        .w_full()
        .fill(p.popover)
        .padding(10.0)
        .gap(8.0)
        .on_drop_hover(|s: &mut H, over: bool, _tx: &mut Tx| s.qc_state_mut().drag_active = over)
        .on_drop_files(|s: &mut H, paths: &[std::path::PathBuf], _tx: &mut Tx| {
            s.qc_state_mut().drag_active = false;
            s.qc_read_files(paths);
        });
    // `shadow-dialog` for the starter, `shadow-composer` inside the window's card.
    let mut shell = if is_starter {
        card_frame(card, compact, |card| card.squircle(RADII.composer), p)
    } else {
        p.elevation.composer.iter().fold(card.squircle(RADII.composer), |card, s| card.box_shadow(to_shadow(s)))
    };
    if compact {
        shell = shell.h_full();
    }

    if !st.attachments.is_empty() {
        let pills = st.attachments.iter().map(|attachment| attachment_pill::<H>(attachment, reduced, p, t));
        shell = shell.child(
            row()
                .key("quick-chat-attachments")
                .label("Attachments")
                .w_full()
                .flex_wrap()
                .gap(6.0)
                .children(pills.collect::<Vec<_>>()),
        );
    }

    // Composer text input. While dictation listens, the words heard follow the draft, read-only.
    let (label, placeholder) = if is_starter {
        ("Ask Aiden anything", "Ask Aiden anything…")
    } else {
        ("Reply in Quick Chat", "Follow up…")
    };
    let heard = (!st.voice.live.trim().is_empty()).then(|| {
        let gap = if st.input.text.is_empty() { "" } else { " " };
        rune::TextEdit::new(format!("{}{gap}{}", st.input.text, st.voice.live.trim()))
    });
    let mut input = text_input(heard.as_ref().unwrap_or(&st.input), t.regular)
        .key(INPUT_KEY)
        .label(label)
        .placeholder(placeholder, p.text3)
        .color(p.text)
        .caret(p.text, p.list_selection)
        .w_full()
        .px(6.0)
        .py(2.0)
        .read_only(heard.is_some());
    if heard.is_none() {
        input = input.on_edit(|s: &mut H| &mut s.qc_state_mut().input);
    }
    if st.input_focused {
        input = input.autofocus();
    }
    let input = input.on_input_paste(|s: &mut H, clip, _tx: &mut Tx| {
        if clip.files().is_empty() && clip.image().is_none() {
            return false;
        }
        if !clip.files().is_empty() {
            s.qc_read_files(clip.files());
        }
        if let Some(image) = clip.image() {
            s.qc_paste_image(image.png());
        }
        clip.text().is_empty()
    });
    let listening = heard.is_some();
    let input = input
        .on_input_key(move |s: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
            let press = s.qc_composer_keys().press(ev, tx);
            run_press(s, press, listening)
        })
        .on_submit(move |s: &mut H, _tx: &mut Tx| {
            let press = s.qc_composer_keys().plain_return();
            let _ = run_press(s, press, listening);
        });
    let input = input.on_key_preview(|s: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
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
    // `max-h-[140px]`, or as much as the compact card leaves.
    let input = scrolling_field("quick-chat-input-scroll", input);
    let input = if compact { input.h_full() } else { input.max_h(140.0) };
    let mut input_row =
        row().key("quick-chat-input-row").w_full().items_start().gap(8.0).child(input.grow(1.0).min_w(0.0));
    if is_starter {
        input_row = input_row.child(
            header_button::<H>(EXPAND_STARTER_KEY, "Expand to Aiden", &lucide::MAXIMIZE_2, 14.0, reduced, p)
                .on_press(|s: &mut H, _| handle_expand(s))
                .build(p, t),
        );
    }
    if compact {
        input_row = input_row.min_h(0.0).shrink().grow(1.0);
    }
    let shell = shell.child(input_row).child(composer_toolbar(host, is_starter, p, t, m));
    if !st.drag_active {
        return shell;
    }
    // `bg-list-hover` while files hang over the card. It is a tint: in main it takes the place of
    // the card's colour, here it lies on it, so the card does not turn see-through.
    let tint = el().key(DRAG_TINT_KEY).a11y_hidden().absolute(0.0, 0.0).w_full().h_full().fill(p.list_hover);
    shell.child(if compact { tint } else { tint.squircle(RADII.composer) })
}

/// Does what a press in the message box means; both send keys send. The words of a live dictation
/// are not the draft yet, so they take no line break.
fn run_press<H: QuickChatHost + ModelsHost>(host: &mut H, press: ComposerPress, listening: bool) -> bool {
    match press {
        ComposerPress::Pass => return false,
        ComposerPress::Unclaimed | ComposerPress::Repeat => {}
        ComposerPress::Act(ComposerKeyAction::Submit | ComposerKeyAction::SubmitAlternate) => handle_send(host),
        ComposerPress::Act(ComposerKeyAction::Newline) if listening => {}
        ComposerPress::Act(ComposerKeyAction::Newline) => insert_newline(&mut host.qc_state_mut().input),
    }
    true
}

/// The bottom row: [+] [target chip (starter only)] ... [model trigger] [mic] [send or stop].
fn composer_toolbar<H: QuickChatHost + ModelsHost>(host: &H, is_starter: bool, p: &Pal, t: &Type, m: &Motion) -> El {
    let st = host.qc_state();
    let reduced = m.reduced;
    let mut left = row().min_w(0.0).shrink().items_center().gap(4.0).child(
        header_button::<H>(ATTACH_BTN_KEY, "Attach files or images", &lucide::PLUS, 16.0, reduced, p)
            .on_press(|s: &mut H, tx| handle_pick_attachments(s, tx))
            .build(p, t),
    );
    if is_starter {
        left = left.child(target_chip(host, reduced, p, t));
    }

    // `AgentModelPopover` (`showDetails={false}`): the main window's trigger, Agent Slider,
    // Other models and stop reassignment, over Quick Chat's own pick. It leads the right-hand
    // group (`justify-end`), so the popover's end edge meets it.
    let look = aiden_feature_models::Look { p: *p, t: *t, m: *m };
    let right = row()
        .items_center()
        .justify_end()
        .gap(4.0)
        .min_w(0.0)
        .grow(1.0)
        .child(aiden_feature_models::popover::agent_model_popover(host, &look))
        .child(voice_button::<H>(st.voice.stage, reduced, p, t));

    // Stop takes Send's place until there is a follow-up to queue.
    let nothing_to_send = st.input.text.trim().is_empty() && st.attachments.is_empty();
    let last = if st.is_generating() && nothing_to_send {
        Button::new(STOP_BTN_KEY, "Stop response")
            .variant(Variant::Filled)
            .size(Size::Small)
            .icon_only()
            .reduced(reduced)
            .on_press(|s: &mut H, _| handle_stop(s))
            .build(p, t)
            .child(stop_square(aiden_ui::components::button::look(p, Variant::Filled, false).ink))
    } else {
        Button::new(SEND_BTN_KEY, if st.is_generating() { "Queue follow-up" } else { "Send" })
            .variant(Variant::Accent)
            .size(Size::Small)
            .icon(&lucide::ARROW_UP)
            .icon_only()
            .icon_size(14.0)
            .disabled(!st.can_send())
            .reduced(reduced)
            .on_press(|s: &mut H, _| handle_send(s))
            .build(p, t)
    };
    row()
        .key("quick-chat-actions")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(left)
        .child(right.child(last))
}

/// `<Square className="size-3 fill-current" />`.
fn stop_square(ink: rune::Color) -> El {
    el().w(10.0).h(10.0).radius(4.0 / 3.0).fill(ink).a11y_hidden()
}

/// The mic (`useVoiceRecorder`): it listens, stops, and waits while the words are written.
fn voice_button<H: QuickChatHost>(stage: QuickChatVoiceStage, reduced: bool, p: &Pal, t: &Type) -> El {
    let press = |s: &mut H, _: &mut Tx| s.qc_toggle_voice();
    match stage {
        QuickChatVoiceStage::Recording => Button::new(VOICE_BTN_KEY, "Stop voice input")
            .variant(Variant::Destructive)
            .size(Size::Small)
            .icon_only()
            .reduced(reduced)
            .on_press(press)
            .build(p, t)
            .child(stop_square(aiden_ui::components::button::look(p, Variant::Destructive, false).ink)),
        stage => {
            let button = header_button::<H>(VOICE_BTN_KEY, "Voice input", &lucide::MIC, 14.0, reduced, p);
            if stage == QuickChatVoiceStage::Transcribing {
                let mark = MarkProps { mark: ActivityMark::HelixCalm, size: 14.0, active: true, level: None };
                return button.content(activity_mark(mark, p.text2, reduced, 0.0)).disabled(true).build(p, t);
            }
            button.on_press(press).build(p, t)
        }
    }
}

fn target_glyph(mode: &QuickChatTargetMode, p: &Pal) -> (&'static rune::Icon, rune::Color) {
    match mode {
        QuickChatTargetMode::Ephemeral => (&lucide::CLOCK, p.status(Tone::Warning).ink),
        QuickChatTargetMode::NoWorkspace => (&lucide::MESSAGE_CIRCLE, p.text2),
        QuickChatTargetMode::Workspace { .. } => (&lucide::FOLDER, p.text2),
    }
}

/// Where the next chat goes: a small transparent button that opens [`target_menu`].
fn target_chip<H: QuickChatHost>(host: &H, reduced: bool, p: &Pal, t: &Type) -> El {
    let st = host.qc_state();
    let label = target_chip_label(&st.target_mode, &host.qc_workspaces());
    let (glyph, ink) = target_glyph(&st.target_mode, p);
    let content = row()
        .min_w(0.0)
        .shrink()
        .items_center()
        .gap(6.0)
        .child(icon(glyph, 14.0).color(ink))
        .child(text(label.clone()).font(t.regular).color(p.text2).min_w(0.0).shrink().nowrap().truncate())
        .child(icon(&lucide::CHEVRON_DOWN, 12.0).color(p.text2).opacity(0.7));
    let chip = Button::new(TARGET_CHIP_KEY, label.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .aria_label(format!("Chat mode: {label}"))
        .content(content)
        .padding(8.0)
        .reduced(reduced)
        .on_press(|s: &mut H, _| toggle_target_popover(s))
        .build(p, t)
        .max_w(152.0)
        .min_w(0.0)
        .shrink();
    menu_trigger(chip, st.target_popover_open)
}

/// The target chip's menu: Temporary, No workspace, the project workspaces, and another folder.
fn target_menu<H: QuickChatHost + ModelsHost>(host: &H, p: &Pal, t: &Type, m: &Motion) -> Option<El> {
    let st = host.qc_state();
    if !st.target_popover_open {
        return None;
    }
    let radio = |id: &str, label: &str, sublabel: Option<&str>, mode: &QuickChatTargetMode| {
        let (glyph, ink) = target_glyph(mode, p);
        let mut item = MenuItem::new(id, label).icon(glyph).icon_ink(ink);
        item.sublabel = sublabel.map(str::to_owned);
        MenuEntry::Radio { item, checked: st.target_mode == *mode }
    };
    let mut entries = vec![
        radio(
            "ephemeral",
            "Temporary",
            Some("Hidden from sidebar until saved or attached"),
            &QuickChatTargetMode::Ephemeral,
        ),
        radio(
            "no-workspace",
            "No workspace",
            Some("Saved to Chats without a project folder"),
            &QuickChatTargetMode::NoWorkspace,
        ),
    ];
    let workspaces: Vec<QuickChatWorkspace> = host.qc_workspaces().into_iter().filter(|w| !w.no_workspace).collect();
    if !workspaces.is_empty() {
        entries.push(MenuEntry::Separator);
    }
    for ws in &workspaces {
        let mode = QuickChatTargetMode::Workspace { workspace_id: ws.id.clone() };
        entries.push(radio(&format!("ws-{}", ws.id), &ws.name, None, &mode));
    }
    entries.push(MenuEntry::Separator);
    entries.push(MenuItem::new("open-folder", "Open folder…").icon(&lucide::FOLDER_PLUS).into());
    Some(
        menu(
            TARGET_ROW_KEY,
            TARGET_CHIP_KEY,
            &entries,
            st.menu_row,
            MenuHandlers {
                select: std::rc::Rc::new(|s: &mut H, id: &str, tx: &mut Tx| {
                    toggle_target_popover(s);
                    let mode = match id {
                        "ephemeral" => QuickChatTargetMode::Ephemeral,
                        "no-workspace" => QuickChatTargetMode::NoWorkspace,
                        "open-folder" => return s.qc_open_folder(FolderUse::Target, tx),
                        id => QuickChatTargetMode::Workspace {
                            workspace_id: id.strip_prefix("ws-").unwrap_or(id).to_owned(),
                        },
                    };
                    s.qc_state_mut().target_mode_touched = true;
                    s.qc_state_mut().target_mode = mode;
                }),
                highlight: std::rc::Rc::new(|s: &mut H, row| s.qc_state_mut().menu_row = row),
                dismiss: Box::new(|s: &mut H, _| {
                    if s.qc_state().target_popover_open {
                        toggle_target_popover(s);
                    }
                }),
            },
            m,
            p,
            t,
        )
        .anchored(TARGET_CHIP_KEY, Side::Top, Align::Start, 8.0)
        .key(TARGET_POPOVER_KEY)
        .label("Quick chat destination")
        .w(256.0)
        // The grown window's room above the chip; a long list of workspaces scrolls.
        .max_h(420.0)
        .scroll(ScrollSpec::default()),
    )
}
