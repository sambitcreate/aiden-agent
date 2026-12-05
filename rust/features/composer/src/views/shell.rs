//! `Composer` (`composer.tsx`): the shell, the message box (spellcheck on, D28), attachment
//! chips, the slash palette, status lines, the footer (attach, context meter, thinking and model
//! slots, Send / Queue / Steer / Stop, D9) and the docked rows above it.

use aiden_composer_core::draft_store::{DraftDelivery, merge_restored_guidance, merge_staged_composer_text};
use aiden_composer_core::placeholder::{PlaceholderInput, composer_placeholder};
use aiden_composer_core::submission::BusySendMode;
use aiden_icons::lucide;
use aiden_slash::catalog::{SLASH_COMMANDS, SlashCommandDefinition, SlashCommandIcon};
use aiden_slash::core::{
    SlashResult, SlashSession, SlashSessionKind, SlashTriggerInput, complete_slash_command_token, consume_slash_token,
    derive_slash_session, rank_slash_results, slash_command_waits_for_argument,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{PopupMotion, menu_trigger, popup_motion};
use aiden_ui::pal::Tone;
use aiden_ui::shape::ShapeExt;
use aiden_ui::{Motion, Pal, Type};
use rune::{Align, Cx, El, Key, KeyEvent, LiveRegion, Side, Tx, col, el, icon, row, text, text_input};

use super::headline::new_chat_headline;
use super::meter::context_meter;
use super::notices::{ExpiryNotice, expiry_notice, spending_notice};
use super::picker::{open_picker, workspace_picker};
use super::question::{ask_user_question_composer, focus_proxy};
use super::todo::todo_panel;
use super::{css_mix, kit, shadows};
use crate::{ComposerHost, ComposerSlot, SendMode, SubmittedDraft};

/// The message box's key.
pub const COMPOSER_INPUT_KEY: &str = "composer-input";
/// The shell's key.
pub const COMPOSER_KEY: &str = "composer";
const SLASH_KEY: &str = "slash-palette";

/// The commands v0.1 runs (the rest of the catalog is hidden, D10).
fn active_commands() -> Vec<SlashCommandDefinition> {
    SLASH_COMMANDS.iter().filter(|c| c.active_in_v0_1()).copied().collect()
}

/// The palette's session for the current draft, unless Esc dismissed its token.
fn slash_session<H: ComposerHost>(h: &H) -> Option<SlashSession> {
    let edit = &h.composer().edit;
    let session = derive_slash_session(&SlashTriggerInput {
        draft: &edit.text,
        selection_start: edit.anchor.min(edit.focus),
        selection_end: edit.anchor.max(edit.focus),
        composing: edit.is_composing(),
        tracker: None,
    })?;
    if session.kind != SlashSessionKind::Command
        || h.composer().slash.dismissed.as_deref() == Some(session.token.as_str())
    {
        return None;
    }
    Some(session)
}

/// The palette's rows: `(option id, command)`.
fn slash_rows(session: &SlashSession, commands: &[SlashCommandDefinition]) -> Vec<(String, SlashCommandDefinition)> {
    rank_slash_results(&session.query, &[], SlashSessionKind::Command, commands)
        .map(|ranked| {
            ranked
                .results
                .into_iter()
                .filter_map(|r| match r {
                    SlashResult::Command { id, command, .. } => Some((id, *command)),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn pick_command<H: ComposerHost>(h: &mut H, session: &SlashSession, command: &SlashCommandDefinition, tx: &mut Tx) {
    let draft = h.composer().edit.text.clone();
    if slash_command_waits_for_argument(command) && session.argument.trim().is_empty() {
        let (completed, caret) = complete_slash_command_token(&draft, session.token_start, command);
        let edit = &mut h.composer_mut().edit;
        edit.text = completed;
        edit.set_caret(caret);
    } else {
        let rest = consume_slash_token(&draft, session);
        let edit = &mut h.composer_mut().edit;
        edit.text = rest.trim_start().to_owned();
        edit.set_caret(edit.text.len());
        h.composer_mut().slash = crate::SlashUi::default();
        h.run_slash_command(command.name, session.argument.trim());
    }
    tx.focus(COMPOSER_INPUT_KEY, false);
}

/// What the composer says when another surface stages text into the draft.
pub const STAGED_TEXT_NOTICE: &str = "A visual added a follow-up to your draft.";

/// Takes a delivery from the draft store into the open composer (`subscribeGuidanceRestore`,
/// `subscribeStagedComposerText`, `subscribeUnsentMessageRestore`): undelivered guidance and
/// unsent text merge after the live draft, staged text says where it came from unless the
/// stager asked for no notice, and an unsent message's attachments come back as chips.
pub fn deliver_draft<H: ComposerHost>(h: &mut H, delivery: DraftDelivery) {
    let current = h.composer().edit.text.clone();
    let (text, notice) = match delivery {
        DraftDelivery::Guidance(guidance) => (merge_restored_guidance(&current, &guidance), None),
        DraftDelivery::Staged { text, options } => (
            merge_staged_composer_text(&current, &text, options.once),
            match options.notice {
                None => Some(STAGED_TEXT_NOTICE.to_owned()),
                Some(notice) => notice,
            },
        ),
        DraftDelivery::Restored { text, attachments, .. } => {
            h.composer_mut().attachments.extend(attachments);
            (merge_restored_guidance(&current, &[text]), None)
        }
    };
    let edit = &mut h.composer_mut().edit;
    edit.text = text;
    edit.set_caret(edit.text.len());
    if let Some(notice) = notice {
        h.toast(&notice, None);
    }
}

/// Sends, queues or steers the draft (D9). Empty drafts, a stopping reply and a not-ready
/// chat send nothing.
pub fn submit<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    let snap = h.snapshot();
    let state = h.composer();
    let text = state.edit.text.clone();
    let attachments = state.attachments.clone();
    if state.sending || (text.trim().is_empty() && attachments.is_empty()) {
        return;
    }
    let mode = if snap.is_generating {
        if snap.stopping {
            return;
        }
        if snap.busy_mode == BusySendMode::Steer && snap.steer_available && attachments.is_empty() {
            SendMode::Steer
        } else {
            SendMode::Queue
        }
    } else if snap.ready {
        SendMode::Send
    } else {
        return;
    };
    h.composer_mut().sending = true;
    let result = h.send(SubmittedDraft { text, attachments }, mode);
    let state = h.composer_mut();
    state.sending = false;
    match result {
        Ok(()) => {
            state.edit = rune::TextEdit::new("");
            state.attachments.clear();
            state.send_error = None;
            state.slash = crate::SlashUi::default();
        }
        Err(reason) => state.send_error = Some(reason),
    }
    tx.focus(COMPOSER_INPUT_KEY, false);
}

/// The shell's capture-phase keys: the slash palette's arrows, Enter, Tab and Esc, and Esc from
/// an empty message stopping the reply.
fn shell_keys<H: ComposerHost>(h: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if tx.focused().is_none_or(|k| !k.ends_with(COMPOSER_INPUT_KEY)) {
        return false;
    }
    if let Some(session) = slash_session(h) {
        let rows = slash_rows(&session, &active_commands());
        if !rows.is_empty() {
            let current = h
                .composer()
                .slash
                .selected
                .as_ref()
                .and_then(|id| rows.iter().position(|(rid, _)| rid == id))
                .unwrap_or(0);
            let last = rows.len() - 1;
            match ev.key {
                Key::Down | Key::Up => {
                    let next = if ev.key == Key::Down {
                        if current >= last { 0 } else { current + 1 }
                    } else if current == 0 {
                        last
                    } else {
                        current - 1
                    };
                    h.composer_mut().slash.selected = rows.get(next).map(|(id, _)| id.clone());
                    // The listbox scrolls; keep the keyboard's row in view.
                    if let Some((_, command)) = rows.get(next) {
                        tx.scroll_into_view_in(SLASH_KEY, slash_option_key(command));
                    }
                    return true;
                }
                Key::Enter | Key::Tab if !ev.mods.shift => {
                    if let Some((_, command)) = rows.get(current) {
                        pick_command(h, &session, command, tx);
                    }
                    return true;
                }
                Key::Escape => {
                    h.composer_mut().slash.dismissed = Some(session.token.clone());
                    return true;
                }
                _ => {}
            }
        }
    }
    if ev.key == Key::Escape && !ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
        let snap = h.snapshot();
        let draft_empty = h.composer().edit.text.is_empty() && h.composer().attachments.is_empty();
        if snap.is_generating && !snap.stopping && draft_empty && !h.composer().edit.is_composing() {
            h.stop();
            return true;
        }
    }
    false
}

/// `ICONS[command.icon]` (`composer-slash-palette.tsx`).
fn command_icon(icon: SlashCommandIcon) -> &'static rune::Icon {
    use SlashCommandIcon as I;
    match icon {
        I::Access => &lucide::LOCK_KEYHOLE,
        I::Appearance => &lucide::PALETTE,
        I::Assistant => &lucide::BOT,
        I::Chat => &lucide::MESSAGE_SQUARE,
        I::Check => &lucide::LIST_CHECKS,
        I::Copy => &lucide::CLIPBOARD,
        I::Clone => &lucide::COPY_PLUS,
        I::Design => &lucide::PENCIL_RULER,
        I::Editor => &lucide::CODE_XML,
        I::Environment => &lucide::FOLDER_COG,
        I::Export => &lucide::DOWNLOAD,
        I::Fork => &lucide::GIT_FORK,
        I::Hotkeys => &lucide::KEYBOARD,
        I::Mcp => &lucide::SERVER,
        I::Model => &lucide::MONITOR_COG,
        I::New => &lucide::PLUS,
        I::Logout => &lucide::LOG_OUT,
        I::Providers => &lucide::WRENCH,
        I::PullRequest => &lucide::GIT_PULL_REQUEST,
        I::Goal => &lucide::REPEAT,
        I::Rename => &lucide::PENCIL,
        I::Review => &lucide::FILE_SEARCH,
        I::Settings => &lucide::SETTINGS,
        I::Sidebar => &lucide::PANEL_LEFT,
        I::Skills => &aiden_icons::marks::AIDEN,
        I::Session => &lucide::INFO,
        I::Terminal => &lucide::SQUARE_TERMINAL,
        I::Worktree => &lucide::FOLDER_GIT_2,
    }
}

/// `max-h-[min(24rem,52vh)]`: the list's cap (the anchored overlay also fits the room above).
const SLASH_LIST_MAX_H: f32 = 384.0;
/// The `52vh` half of the cap.
const SLASH_LIST_MAX_VH: f32 = 0.52;
/// The list's `mask-image` ramps: transparent at the edge to opaque `0.4rem` in.
const SLASH_LIST_EDGE_FADE: f32 = 6.4;
/// `max-[520px]:hidden`: a narrower window drops the detail column.
const SLASH_DETAIL_MIN_VIEWPORT_W: f32 = 520.0;

/// `min(24rem, 52vh)`, or the 24rem cap alone before the host reports the window's height.
pub fn slash_list_max_height(viewport_h: f32) -> f32 {
    if viewport_h > 0.0 { SLASH_LIST_MAX_H.min(viewport_h * SLASH_LIST_MAX_VH) } else { SLASH_LIST_MAX_H }
}

fn slash_option_key(command: &SlashCommandDefinition) -> String {
    format!("slash-option-{}", command.name)
}

/// The slash palette: an out-of-flow overlay over the shell's top edge (`absolute inset-x-3
/// bottom-full mb-2 rounded-dialog bg-popover/98 shadow-popover`), so it never resizes the dock.
fn slash_palette<H: ComposerHost + 'static>(host: &H, p: &Pal, t: &Type) -> El {
    let Some(session) = slash_session(host) else { return el() };
    let commands = active_commands();
    let truncated = rank_slash_results(&session.query, &[], SlashSessionKind::Command, &commands)
        .map(|ranked| ranked.truncated)
        .unwrap_or(false);
    let rows = slash_rows(&session, &commands);
    if rows.is_empty() {
        return el();
    }
    let selected =
        host.composer().slash.selected.as_ref().and_then(|id| rows.iter().position(|(rid, _)| rid == id)).unwrap_or(0);
    let width = (host.composer().shell_width - 24.0).max(0.0);
    // `max-w-[58%]` of the row: the palette less its padding (8 each side) and the row's (10).
    let detail_max = if width > 0.0 { (width - 36.0).max(0.0) * 0.58 } else { f32::INFINITY };
    let [viewport_w, viewport_h] = host.composer().viewport;
    let show_detail = viewport_w <= 0.0 || viewport_w >= SLASH_DETAIL_MIN_VIEWPORT_W;
    let mut list = col()
        .key(SLASH_KEY)
        .role("listbox")
        .label("Slash commands")
        .w_full()
        .padding(8.0)
        .max_h(slash_list_max_height(viewport_h))
        .shrink()
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .clip_fade_linear(0.0, SLASH_LIST_EDGE_FADE, 0.0, SLASH_LIST_EDGE_FADE);
    for (i, (id, command)) in rows.into_iter().enumerate() {
        let on = i == selected;
        let session = session.clone();
        let detail = show_detail.then(|| {
            text(command.description)
                .font(t.small)
                .color(p.text3)
                .truncate()
                .min_w(0.0)
                .max_w(detail_max)
                .align(Align::End)
        });
        list = list.child(
            row()
                .key(slash_option_key(&command))
                .role("option")
                .label(format!("/{} {}", command.name, command.title))
                .description(command.description)
                .focus_selected(on)
                .items_center()
                .gap(8.0)
                .min_h(40.0)
                .px(10.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.menu)
                .fill(if on { p.control } else { aiden_ui::pal::CLEAR })
                .hover_fill(if on { p.control } else { p.list_hover })
                .on_press_tx(move |h: &mut H, tx: &mut Tx| pick_command(h, &session, &command, tx))
                .child(row().w(28.0).h(28.0).items_center().justify_center().child(
                    icon(command_icon(command.icon), 18.0).color(if on { p.text } else { p.text2 }).a11y_hidden(),
                ))
                .child(
                    row().min_w(0.0).grow(1.0).child(
                        text(command.title)
                            .font(rune::TextStyle { weight: 500.0, ..t.strong })
                            .color(p.text)
                            .truncate()
                            .min_w(0.0),
                    ),
                )
                .children(detail)
                .child(el().key(id).a11y_hidden()),
        );
    }
    let mut palette = col()
        .key("slash-palette-overlay")
        .clip_rounded(aiden_theme::generated::RADII.dialog)
        .radius(aiden_theme::generated::RADII.dialog)
        .fill(p.popover.alpha(p.popover.a * 0.98))
        .backdrop_blur(24.0)
        .anchored_fit(COMPOSER_KEY.to_owned(), Side::Top, Align::Center, 8.0)
        .child(list);
    if width > 0.0 {
        palette = palette.w(width);
    }
    if truncated {
        palette = palette.child(
            text("Refine the query to see more results.")
                .font(t.mini)
                .color(p.text3)
                .px(12.0)
                .py(6.0)
                .w_full()
                .border_sides([1.0, 0.0, 0.0, 0.0], p.separator),
        );
    }
    shadows(palette, p.elevation.popover)
}

fn queued_row<H: ComposerHost + 'static>(host: &H, p: &Pal, t: &Type) -> El {
    let queued = &host.snapshot().queued;
    if queued.is_empty() {
        return el();
    }
    let mut list = col().key("queued-messages").role("list").label("Queued messages").gap(4.0).mb(6.0);
    for message in queued {
        let id = message.id.clone();
        list = list.child(
            row()
                .key(format!("queued-{}", message.id))
                .role("listitem")
                .label(message.text.clone())
                .items_center()
                .gap(8.0)
                .px(12.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.card)
                .fill(p.well)
                .child(icon(&lucide::CLOCK, 14.0).color(p.text3))
                .child(text(message.text.clone()).font(t.small).color(p.text2).truncate().min_w(0.0).grow(1.0))
                .child(
                    Button::<H>::new(format!("queued-remove-{}", message.id), "Remove queued message")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::X)
                        .icon_only()
                        .on_press(move |h: &mut H, _| h.remove_queued(&id))
                        .build(p, t),
                ),
        );
    }
    list
}

/// `mb-1.5 flex flex-wrap gap-2 px-1.5`; each chip `min-h-10 gap-1.5 rounded-control
/// bg-control pl-1.5 pr-0` with a 28 pt thumbnail (or a 16 pt tertiary file glyph), the name
/// at most 10 rem, and a 40 pt tertiary remove button.
fn attachment_chips<H: ComposerHost + 'static>(host: &H, p: &Pal, t: &Type) -> El {
    let attachments = &host.composer().attachments;
    if attachments.is_empty() {
        return el();
    }
    let radius = aiden_theme::generated::RADII.control;
    let mut chips =
        row().key("composer-attachments").role("list").label("Attachments").flex_wrap().gap(8.0).px(6.0).mb(6.0);
    for (index, a) in attachments.iter().enumerate() {
        let name = a.name.as_str().to_owned();
        let leading = if a.kind == aiden_protocol::AttachmentKind::Image && a.data.is_some() {
            let thumb =
                el().w(28.0).h(28.0).radius(4.0).clip_rounded(4.0).fill(p.control).role("img").label(name.clone());
            match host.attachment_thumbnail(a) {
                Some(image) => thumb.pixels(image.pixels()),
                None => thumb,
            }
        } else {
            icon(&lucide::FILE_TEXT, 16.0).color(p.text3).a11y_hidden()
        };
        chips = chips.child(
            row()
                .key(format!("attachment-{}", a.id))
                .role("listitem")
                .label(name.clone())
                .items_center()
                .gap(6.0)
                .min_h(40.0)
                .pl(6.0)
                .pr(0.0)
                .radius(radius)
                .fill(p.control)
                .child(leading)
                .child(text(name.clone()).font(t.small).color(p.text).truncate().max_w(160.0))
                .child(
                    row()
                        .key(format!("attachment-remove-{}", a.id))
                        .role("button")
                        .label(format!("Remove {name}"))
                        .focusable(true)
                        .w(40.0)
                        .h(40.0)
                        .items_center()
                        .justify_center()
                        .radius(radius)
                        .hover_fill(p.list_hover)
                        .press_fill(p.list_selection)
                        .focus_fill(p.list_selection)
                        .no_focus_ring()
                        .child(icon(&lucide::X, 14.0).color(p.text3).a11y_hidden())
                        .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                            let list = &mut h.composer_mut().attachments;
                            if index < list.len() {
                                list.remove(index);
                            }
                            tx.focus(COMPOSER_INPUT_KEY, false);
                        }),
                ),
        );
    }
    chips
}

/// The busy send modes (`BUSY_SEND_MODES`, `busy-send-button.tsx`): label, menu detail and
/// the label button's accessible name.
const BUSY_SEND_MODES: [(BusySendMode, &str, &str, &str); 2] = [
    (BusySendMode::Steer, "Steer", "Add guidance without stopping", "Steer response"),
    (BusySendMode::Queue, "Queue", "Run after this response", "Queue message"),
];

/// `BUSY_SEND_HOLD_MS`: holding the label this long opens the mode menu.
const BUSY_SEND_HOLD: std::time::Duration = std::time::Duration::from_millis(450);

/// The busy send group and its menu's keys.
const BUSY_GROUP_KEY: &str = "composer-busy-group";
const BUSY_MENU_KEY: &str = "composer-busy-menu";

fn busy_menu_row_key(mode: BusySendMode) -> String {
    format!("{BUSY_MENU_KEY}-{}", if mode == BusySendMode::Steer { "steer" } else { "queue" })
}

/// Whether Steer can be chosen (`steerEligible`: the host steers and nothing is attached).
fn steer_eligible<H: ComposerHost>(h: &H) -> bool {
    h.snapshot().steer_available && h.composer().attachments.is_empty()
}

/// Whether the label sends (`canSend` and not settling a Stop).
fn busy_can_submit<H: ComposerHost>(h: &H) -> bool {
    let snap = h.snapshot();
    let state = h.composer();
    let has_draft = !state.edit.text.trim().is_empty() || !state.attachments.is_empty();
    has_draft && !snap.stopping && !state.sending
}

/// Opens the mode menu with the first enabled mode highlighted (Radix's keyboard open).
fn open_busy_menu<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    let first = BUSY_SEND_MODES.iter().position(|(mode, ..)| *mode != BusySendMode::Steer || steer_eligible(h));
    let state = h.composer_mut();
    state.busy_menu_open = true;
    state.busy_menu_highlight = first;
    if let Some((mode, ..)) = first.and_then(|i| BUSY_SEND_MODES.get(i)) {
        tx.focus(busy_menu_row_key(*mode), true);
    }
}

fn close_busy_menu<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    let state = h.composer_mut();
    state.busy_menu_open = false;
    state.busy_menu_highlight = None;
    tx.focus(COMPOSER_INPUT_KEY, false);
}

/// `pick`: choosing a mode also sends the draft in it; with nothing to send it only switches.
fn pick_busy_mode<H: ComposerHost>(h: &mut H, mode: BusySendMode, tx: &mut Tx) {
    if mode == BusySendMode::Steer && !steer_eligible(h) {
        return;
    }
    close_busy_menu(h, tx);
    h.set_busy_mode(mode);
    if busy_can_submit(h) {
        submit(h, tx);
    }
}

/// The mode menu's keys: arrows move between enabled modes (no wrap), Return/Space pick,
/// Escape and Tab close.
fn busy_menu_keys<H: ComposerHost>(h: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let enabled: Vec<usize> = (0..BUSY_SEND_MODES.len())
        .filter(|i| BUSY_SEND_MODES.get(*i).is_some_and(|(m, ..)| *m != BusySendMode::Steer || steer_eligible(h)))
        .collect();
    let current = h.composer().busy_menu_highlight;
    let at = current.and_then(|c| enabled.iter().position(|i| *i == c));
    match ev.key {
        Key::Down | Key::Up => {
            let next = match (at, ev.key == Key::Down) {
                (None, true) => enabled.first().copied(),
                (None, false) => enabled.last().copied(),
                (Some(a), true) => enabled.get((a + 1).min(enabled.len().saturating_sub(1))).copied(),
                (Some(a), false) => enabled.get(a.saturating_sub(1)).copied(),
            };
            h.composer_mut().busy_menu_highlight = next;
            if let Some((mode, ..)) = next.and_then(|i| BUSY_SEND_MODES.get(i)) {
                tx.focus(busy_menu_row_key(*mode), true);
            }
            true
        }
        Key::Enter => {
            if let Some((mode, ..)) = current.and_then(|i| BUSY_SEND_MODES.get(i)) {
                pick_busy_mode(h, *mode, tx);
            }
            true
        }
        Key::Escape | Key::Tab => {
            close_busy_menu(h, tx);
            true
        }
        _ => false,
    }
}

/// `DropdownMenuContent side="top" align="end" className="w-64"` with a radio group: each
/// row `py-1.5`, the label over a small tertiary detail line, Steer disabled when it can't run.
fn busy_menu<H: ComposerHost + 'static>(host: &H, mode: BusySendMode, m: &Motion, p: &Pal, t: &Type) -> El {
    let highlighted = host.composer().busy_menu_highlight;
    let steer_ok = steer_eligible(host);
    let mut content = col()
        .key(BUSY_MENU_KEY)
        .role("menu")
        .label("Choose message action")
        .w(256.0)
        .radius(aiden_theme::generated::RADII.popover)
        .fill(p.popover)
        .padding(4.0)
        .anchored(BUSY_GROUP_KEY.to_owned(), Side::Top, Align::End, 6.0)
        .modal_tx(true, |h: &mut H, tx: &mut Tx| close_busy_menu(h, tx))
        .on_key(busy_menu_keys::<H>);
    for (i, (entry, label, detail, _)) in BUSY_SEND_MODES.iter().enumerate() {
        let entry = *entry;
        let disabled = entry == BusySendMode::Steer && !steer_ok;
        let lit = highlighted == Some(i) && !disabled;
        let checked = entry == mode;
        let (fill, ink, detail_ink) = if lit {
            (p.fill_accent.rest, p.fill_accent.foreground, p.fill_accent.foreground)
        } else {
            (aiden_ui::pal::CLEAR, p.text, p.text3)
        };
        let mut item = row()
            .key(busy_menu_row_key(entry))
            .role("menuitemradio")
            .label(*label)
            .description(*detail)
            .checked(checked)
            .focusable(!disabled)
            .no_focus_ring()
            .items_center()
            .min_h(28.0)
            .pl(28.0)
            .pr(8.0)
            .py(6.0)
            .radius(aiden_theme::generated::RADII.menu)
            .fill(fill);
        if checked {
            item = item
                .child(el().absolute(8.0, 0.0).h_full().items_center().child(icon(&lucide::CHECK, 14.0).color(ink)));
        }
        item = item.child(
            col()
                .min_w(0.0)
                .child(text(*label).font(t.regular).color(ink))
                .child(text(*detail).font(t.small).color(detail_ink)),
        );
        if disabled {
            item = item.opacity(aiden_ui::components::DISABLED_OPACITY).aria_disabled(true);
        } else {
            item = item.on_press_tx(move |h: &mut H, tx: &mut Tx| pick_busy_mode(h, entry, tx)).on_hover_change(
                move |h: &mut H, inside: bool, _tx: &mut Tx| {
                    h.composer_mut().busy_menu_highlight = inside.then_some(i);
                },
            );
        }
        content = content.child(item);
    }
    popup_motion(shadows(content, p.elevation.popover), PopupMotion::Popover(Side::Top), m)
}

/// `BusySendButton`: one accent pill (`squircle-action-group`) whose label sends in the current
/// mode and whose chevron opens the mode menu; holding the label 450 ms, a secondary click, or
/// Up/Down on it opens the menu too. With nothing to send the group dims to 60% and the label
/// is `aria-disabled` (the menu still opens).
fn busy_send_button<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let snap = host.snapshot();
    let state = host.composer();
    let mode = if snap.busy_mode == BusySendMode::Steer && steer_eligible(host) {
        BusySendMode::Steer
    } else {
        BusySendMode::Queue
    };
    let (label, action) = BUSY_SEND_MODES
        .iter()
        .find(|(m, ..)| *m == mode)
        .map_or(("Queue", "Queue message"), |(_, label, _, action)| (*label, *action));
    let can_submit = busy_can_submit(host);
    let open = state.busy_menu_open;
    let ink = aiden_ui::components::button::look(p, Variant::Accent, false).ink;
    let send = Button::<H>::new("composer-busy-send", label)
        .variant(Variant::Accent)
        .size(Size::Small)
        .on_press(|h: &mut H, tx| {
            // A hold that opened the menu is not also a send.
            if std::mem::take(&mut h.composer_mut().busy_hold_opened) {
                return;
            }
            if busy_can_submit(h) {
                submit(h, tx);
            }
        })
        .build(p, t)
        // `.squircle-action-group > button { border-radius: 0 }`: the group rounds the ends.
        .flush()
        .label(action)
        .aria_disabled(!can_submit)
        .pl(10.0)
        .pr(4.0)
        .help("Click to send · hold for options")
        .on_drag(|h: &mut H, d: &mut rune::Drag, tx: &mut Tx| match d.phase {
            rune::Phase::Down => {
                h.composer_mut().busy_hold_opened = false;
                tx.drag_repeat_after(BUSY_SEND_HOLD);
            }
            rune::Phase::Move if tx.drag_repeat() && !h.composer().busy_menu_open => {
                h.composer_mut().busy_hold_opened = true;
                open_busy_menu(h, tx);
            }
            _ => {}
        })
        .on_secondary_press(|h: &mut H, _press: rune::PointerPress, tx: &mut Tx| open_busy_menu(h, tx))
        .on_key(|h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
            if matches!(ev.key, Key::Up | Key::Down) {
                open_busy_menu(h, tx);
                return true;
            }
            false
        });
    let chevron = menu_trigger(
        Button::<H>::new("composer-busy-mode", "Choose message action")
            .variant(Variant::Accent)
            .size(Size::Small)
            .icon_only()
            .on_press(|h: &mut H, tx| {
                if h.composer().busy_menu_open {
                    close_busy_menu(h, tx);
                } else {
                    open_busy_menu(h, tx);
                }
            })
            .build(p, t)
            .flush()
            .w(24.0)
            .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(ink).a11y_hidden()),
        open,
    );
    let group = row()
        .key(BUSY_GROUP_KEY)
        .items_center()
        .squircle(aiden_theme::generated::RADII.button)
        .clip_rounded(aiden_ui::shape::squircle_radius(aiden_theme::generated::RADII.button))
        .opacity(if can_submit { 1.0 } else { 0.6 })
        .child(send)
        .child(chevron);
    // The menu sits beside the group, not in it: the group clips to its squircle.
    let mut out = row().items_center().child(group);
    if open {
        out = out.child(busy_menu(host, mode, m, p, t));
    }
    out
}

fn send_controls<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let snap = host.snapshot();
    let state = host.composer();
    let has_draft = !state.edit.text.trim().is_empty() || !state.attachments.is_empty();
    let mut out = row().items_center().gap(4.0);
    if snap.is_generating {
        let ink = aiden_ui::components::button::look(p, Variant::Filled, false).ink;
        out = out.child(busy_send_button(host, m, p, t)).child(
            Button::<H>::new("composer-stop", "Stop generating")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon_only()
                .disabled(snap.stopping)
                .on_press(|h: &mut H, _| h.stop())
                .build(p, t)
                // `<Square className="fill-current" />`: lucide's 18-of-24 square, rx 2, filled.
                .child(el().w(12.0).h(12.0).radius(4.0 / 3.0).fill(ink).a11y_hidden())
                .help("Stop generating (Esc from an empty message)")
                .shortcut_hint("Escape"),
        );
    } else {
        out = out.child(
            Button::<H>::new("composer-send", "Send message")
                .variant(Variant::Accent)
                .size(Size::Small)
                .icon(&lucide::ARROW_UP)
                .icon_only()
                .disabled(!has_draft || !snap.ready || state.sending)
                .on_press(|h: &mut H, tx| submit(h, tx))
                .build(p, t),
        );
    }
    out
}

/// The composer: docked rows, the questionnaire or the shell, and the footer.
pub fn composer<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let snap = host.snapshot();
    let state = host.composer();
    let mut out = col().key("composer-dock").w_full().gap(6.0);

    out = out.child(todo_panel::<H>(snap.todo.as_ref(), state.todo_open, m, p, t));
    if let Some(spending) = &snap.spending {
        out = out.child(spending_notice::<H>(spending, state.spending_allowing, p, t));
    }
    if let Some(expiry) = snap.expiry {
        out = out.child(expiry_notice::<H>(
            ExpiryNotice { state: expiry, queued: snap.is_generating, sending: state.late_sending },
            p,
            t,
        ));
    }
    if let Some(card) = host.slot(ComposerSlot::ApprovalCard, p, t) {
        out = out.child(card);
    }
    out = out.child(queued_row(host, p, t));

    if let Some(prompt) = &snap.question {
        return out.child(focus_proxy::<H>()).child(ask_user_question_composer::<H>(
            prompt,
            &state.question,
            snap.question_ms_left,
            p,
            t,
        ));
    }

    let placeholder = composer_placeholder(PlaceholderInput {
        ready: snap.ready,
        readiness_message: snap.readiness_message.as_deref(),
        has_messages: snap.has_messages,
        chat_id: &snap.chat_id,
    });
    let editor = text_input(&state.edit, t.regular)
        .key(COMPOSER_INPUT_KEY)
        .label("Message")
        .description("Drag files here or paste an image to attach it. Use Attach files or images to choose files with the keyboard.")
        .placeholder(placeholder, p.text3)
        .spellcheck(true)
        .color(p.text)
        .w_full()
        .min_h(24.0)
        .max_h(192.0)
        .px(6.0)
        .py(4.0)
        .on_edit(|h: &mut H| {
            let state = h.composer_mut();
            state.send_error = None;
            &mut state.edit
        })
        .on_submit(|h: &mut H, tx: &mut Tx| submit(h, tx));

    let mut status = col().gap(2.0);
    if !snap.ready && snap.readiness_message.as_deref().is_some_and(|m| !m.is_empty()) {
        status = status.child(
            text(snap.readiness_message.clone().unwrap_or_default())
                .key("composer-readiness")
                .role("status")
                .font(t.small)
                .color(p.text3)
                .px(6.0)
                .pb(4.0)
                .wrap(),
        );
    }
    if let Some(reason) = &snap.send_blocked_reason {
        status = status.child(
            text(reason.clone())
                .key("composer-send-blocked")
                .role("status")
                .font(t.small)
                .color(p.text2)
                .px(6.0)
                .pb(4.0)
                .wrap(),
        );
    }
    if let Some(error) = &state.send_error {
        status = status.child(
            text(error.clone())
                .key("composer-send-error")
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .px(6.0)
                .wrap(),
        );
    }
    if snap.compacting {
        // `flex items-center justify-between gap-2 px-1.5 pb-1`: the status text, then Cancel.
        let mut message = "Compacting chat…".to_owned();
        if snap.queue_during_compaction {
            message.push_str(" Messages you send now wait until it finishes.");
        }
        let mut line =
            row().key("composer-compacting-row").items_center().justify_between().gap(8.0).px(6.0).pb(4.0).child(
                text(message)
                    .key("composer-compacting")
                    .role("status")
                    .live_region(LiveRegion::Polite)
                    .font(t.small)
                    .color(p.text3)
                    .wrap()
                    .min_w(0.0),
            );
        if snap.can_cancel_compaction {
            line = line.child(
                Button::<H>::new("composer-cancel-compaction", "Cancel")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(|h: &mut H, _| h.cancel_compaction())
                    .build(p, t),
            );
        }
        status = status.child(line);
    }

    let leading = row().items_center().gap(4.0).child(
        Button::<H>::new("composer-attach", "Attach files or images")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::PLUS)
            .icon_only()
            .on_press(|h: &mut H, tx| h.pick_files(tx))
            .build(p, t),
    );
    let mut trailing = row().items_center().gap(4.0);
    if snap.show_context_meter {
        trailing = trailing.child(context_meter::<H>(
            snap.context.as_ref(),
            snap.compacting,
            snap.recently_compacted,
            state.meter_open,
            m,
            p,
            t,
        ));
    }
    for slot in [ComposerSlot::ThinkingControl, ComposerSlot::ModelTrigger] {
        if let Some(el_) = host.slot(slot, p, t) {
            trailing = trailing.child(el_);
        }
    }
    trailing = trailing.child(send_controls(host, m, p, t));
    let footer =
        row().key("composer-footer").items_center().justify_between().gap(6.0).mt(6.0).child(leading).child(trailing);

    let mut shell = col()
        .key(COMPOSER_KEY)
        .w_full()
        .padding(10.0)
        .squircle(aiden_theme::generated::RADII.composer)
        // `.composer-shell:focus-within`: the surface takes 2% of the primary text colour.
        .fill(if state.focused { css_mix(p.popover, p.text, 98.0) } else { p.popover })
        .on_layout(|h: &mut H, rect: [f32; 4]| h.composer_mut().shell_width = rect[2])
        .on_focus_within_change(|h: &mut H, inside: bool, _tx: &mut Tx| h.composer_mut().focused = inside)
        .on_key_preview(shell_keys::<H>)
        .on_drop_hover(|h: &mut H, over: bool, _tx: &mut Tx| h.composer_mut().drop_hover = over)
        .on_drop_files(|h: &mut H, paths: &[std::path::PathBuf], _tx: &mut Tx| {
            h.composer_mut().drop_hover = false;
            h.attach_paths(paths);
        })
        .child(attachment_chips(host, p, t))
        .child(editor)
        .child(status)
        .child(footer)
        .child(slash_palette(host, p, t));
    if state.drop_hover {
        shell = shell.child(
            row()
                .key("composer-drop-overlay")
                .a11y_hidden()
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .gap(8.0)
                .squircle(aiden_theme::generated::RADII.composer)
                // `bg-popover` covers the draft; the 8% accent tint sits over it.
                .fill(p.popover)
                .child(
                    el().absolute(0.0, 0.0)
                        .w_full()
                        .h_full()
                        .squircle(aiden_theme::generated::RADII.composer)
                        .fill(p.status(Tone::Accent).surface),
                )
                .child(icon(&lucide::PAPERCLIP, 16.0).color(p.accent_text))
                .child(text("Drop to attach").font(t.small_strong).color(p.accent_text)),
        );
    }
    // The context bar sits directly on the card, which overlaps it by 4 (`-mt-1`, `z-10`).
    let card = shadows(shell, p.elevation.composer);
    match context_bar(host, m, p, t) {
        Some(bar) => out.child(col().key("composer-stack").w_full().child(bar).child(card.mt(-4.0))),
        None => out.child(card),
    }
}

/// `composerContextChips(...).barMode` with the v0.1 chips (workspace only: no branch, pull
/// request, follow-through, task or started-chat chips yet): a draft's bar is `full`; a started
/// chat's is `full` when Appearance → auto-hide is off and `hidden` otherwise.
pub fn context_bar_visible(has_messages: bool, auto_hide: bool) -> bool {
    !has_messages || !auto_hide
}

/// `ComposerContextBar` (`composer-context-bar.tsx`): the "Composer workspace bar" strip above
/// the composer card holding the workspace chip (`mx-3 rounded-t-card bg-context-bar px-1.5
/// min-h-8 pb-2 pt-1`). It slides and fades over 180 ms ease-out (`.composer-context-collapse`),
/// at once under Reduce Motion. `None` when the bar is hidden.
fn context_bar<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> Option<El> {
    let snap = host.snapshot();
    let auto_hide = host.appearance().is_none_or(|a| a.config.auto_hide_composer_context);
    if !context_bar_visible(snap.has_messages, auto_hide) {
        return None;
    }
    let card = aiden_theme::generated::RADII.card;
    let motion = if m.reduced { rune::Anim::INSTANT } else { rune::Curve::tween(0.18, rune::Easing::EASE_OUT).into() };
    Some(
        col()
            .key("composer-context-bar")
            .role("group")
            .label("Composer workspace bar")
            .w_full()
            .transition(rune::Transition::offset(0.0, 8.0).combined(rune::Transition::opacity()))
            .transition_motion(motion, motion)
            .child(
                row()
                    .key("composer-context-content")
                    .mx(12.0)
                    .min_w(0.0)
                    .items_center()
                    .gap(2.0)
                    .corners([card, card, 0.0, 0.0])
                    .fill(p.context_bar)
                    .px(6.0)
                    .min_h(32.0)
                    .pt(4.0)
                    .pb(8.0)
                    .child(workspace_picker(host, m, p, t)),
            ),
    )
}

/// The new-chat headline (when the chat is empty) over the composer.
pub fn view<H: ComposerHost + 'static>(host: &H, cx: &Cx<H>) -> El {
    let (p, t) = kit(host, cx);
    let m = Motion::new(host.reduced_motion());
    let snap = host.snapshot();
    // Standalone, the page is the window, so it reports the viewport the slash palette sizes to.
    let mut page = col()
        .key("composer-view")
        .w_full()
        .h_full()
        .justify_end()
        .gap(16.0)
        .padding(16.0)
        .fill(p.window_base)
        .on_layout(|h: &mut H, rect: [f32; 4]| {
            if h.composer().viewport != [rect[2], rect[3]] {
                h.composer_mut().viewport = [rect[2], rect[3]];
            }
        });
    if !snap.has_messages && snap.question.is_none() {
        let workspace = snap.active_workspace_id.as_deref().and_then(|id| snap.workspaces.iter().find(|w| w.id == id));
        page = page.child(row().w_full().justify_center().child(new_chat_headline::<H>(
            workspace,
            Some(open_picker::<H>),
            &p,
            &t,
        )));
    }
    page.child(composer(host, &m, &p, &t))
}
