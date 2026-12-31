//! Prompt history popover (`composer-history-popover.tsx`) and live-fill key/click helpers
//! (`composer-edit-last.test.tsx`).

use std::rc::Rc;

use aiden_composer_core::draft_store::{DraftChips, guidance_without_chips};
use aiden_composer_core::history::{
    CLOSED_COMPOSER_HISTORY, HistoryEntry, HistoryMove, HistoryState, ReplyStatus, detach_composer_history,
    dismiss_composer_history, follow_composer_history, open_composer_history, resolve_composer_history_index,
    select_composer_history_entry, step_composer_history_down, step_composer_history_up,
};
use aiden_composer_core::text::clipped_unicode;
use aiden_icons::lucide;
use aiden_slash::core::quote_submitted_command;
use aiden_ui::components::overlay::{PopupMotion, popup_motion};
use aiden_ui::components::shell::SCROLLBAR_GUTTER;
use aiden_ui::{Motion, Pal, Type};
use rune::{Align, El, LiveRegion, ScrollSpec, Side, Tx, col, el, icon, row, text};

use super::shell::{COMPOSER_INPUT_KEY, COMPOSER_KEY};
use super::{shadows, sr_only};
use crate::ComposerHost;

/// Root key of the prompt history popover.
pub const HISTORY_KEY: &str = "composer-history-popover";
/// Key of the `Message history` listbox.
pub const HISTORY_LIST_KEY: &str = "composer-history-list";
/// Key of the paired reply preview region (`[data-composer-history-reply]`).
pub const HISTORY_REPLY_KEY: &str = "composer-history-reply";

/// Key of one prompt history row (`composer-history-option-<id>`).
pub fn history_option_key(id: &str) -> String {
    format!("composer-history-option-{id}")
}

/// The highlighted history row's key while history is open (the editor's `aria-activedescendant`).
pub(crate) fn active_history_option_key(host: &dyn ComposerHost) -> Option<String> {
    let state = host.composer();
    if !state.history.open || host.composer_history_blocked() {
        return None;
    }
    let entries = host.history_entries();
    let idx = resolve_composer_history_index(&entries, &state.history)?;
    entries.get(idx).map(|entry| history_option_key(&entry.id))
}

/// Paired-reply header for a prompt entry's status (`composer-history-popover.tsx`).
pub fn reply_status_label(status: ReplyStatus) -> &'static str {
    match status {
        ReplyStatus::Answered => "Previous reply",
        ReplyStatus::Failed => "Reply failed",
        ReplyStatus::Blocked => "Blocked by hook",
        ReplyStatus::Stopped => "Reply stopped",
        ReplyStatus::None => "No reply",
        ReplyStatus::Pending => "Waiting for reply…",
    }
}

/// The text a move shows, and the quotes and review comments that were sent with it. The history does
/// not say whether the person or an app wrote a prompt, so none is a command.
fn recalled(h: &dyn ComposerHost, mv: &HistoryMove) -> (String, DraftChips) {
    let (words, chips) = guidance_without_chips(std::slice::from_ref(&mv.text), &h.composer().chips);
    (quote_submitted_command(&words.concat()).into_owned(), chips)
}

/// The chips of the prompt that is looked at, once it becomes the draft.
fn keep_recalled_chips(h: &mut dyn ComposerHost) {
    let entries = h.history_entries();
    let active = resolve_composer_history_index(&entries, &h.composer().history).and_then(|at| entries.get(at));
    let Some(prompt) = active.map(|entry| entry.prompt.clone()) else { return };
    let chips = guidance_without_chips(&[prompt], &h.composer().chips).1;
    h.composer_mut().chips.give_back(&chips);
}

fn apply_history_move(h: &mut dyn ComposerHost, mv: HistoryMove, persist: bool, tx: &mut Tx) {
    let (text, chips) = if mv.state.open || persist {
        recalled(h, &mv)
    } else {
        (quote_submitted_command(&mv.text).into_owned(), DraftChips::default())
    };
    let suppressed = if text.is_empty() { None } else { Some(text.clone()) };
    {
        let state = h.composer_mut();
        state.history = mv.state;
        state.history_palette_suppress = suppressed;
        state.put_back(&text, false);
        state.send_error = None;
        if persist {
            state.chips.give_back(&chips);
        }
    }
    if persist {
        h.persist_draft(&text);
    }
    tx.focus(COMPOSER_INPUT_KEY, false);
}

/// Steps up into or within prompt history on `ArrowUp`. Returns `true` if handled.
pub fn step_history_up(h: &mut dyn ComposerHost, tx: &mut Tx) -> bool {
    if h.overlay_open() || h.composer_history_blocked() {
        return false;
    }
    let entries = h.history_entries();
    if entries.is_empty() {
        return false;
    }
    let state = h.composer();
    if !state.history.open {
        if !state.edit.text.trim().is_empty()
            || !state.attachments.is_empty()
            || !state.grabbed_elements.is_empty()
            || !state.chips.is_empty()
            || !state.mentions.is_empty()
            || state.skill_selection.selected.is_some()
            || super::shell::has_active_design_comments(h)
            || super::shell::has_active_design_element_chips(h)
        {
            return false;
        }
        let Some(mv) = open_composer_history(&entries, &state.edit.text) else {
            return false;
        };
        apply_history_move(h, mv, false, tx);
        if let Some(id) = h.composer().history.active_id.clone() {
            tx.scroll_into_view_in(HISTORY_LIST_KEY, history_option_key(&id));
        }
        return true;
    }
    let Some(mv) = step_composer_history_up(&entries, &state.history) else {
        return false;
    };
    apply_history_move(h, mv, false, tx);
    if let Some(id) = h.composer().history.active_id.clone() {
        tx.scroll_into_view_in(HISTORY_LIST_KEY, history_option_key(&id));
    }
    true
}

/// Steps down within prompt history on `ArrowDown`, returning to the saved draft at the bottom.
pub fn step_history_down(h: &mut dyn ComposerHost, tx: &mut Tx) -> bool {
    let entries = h.history_entries();
    let state = h.composer();
    if !state.history.open {
        return false;
    }
    let Some(mv) = step_composer_history_down(&entries, &state.history) else {
        return false;
    };
    let closed = mv.closed;
    apply_history_move(h, mv, false, tx);
    if closed {
        h.composer_mut().history_palette_suppress = None;
    } else if let Some(id) = h.composer().history.active_id.clone() {
        tx.scroll_into_view_in(HISTORY_LIST_KEY, history_option_key(&id));
    }
    true
}

/// Commits the currently browsed prompt into the draft without sending (`Enter` or row click).
pub fn commit_history(h: &mut dyn ComposerHost, tx: &mut Tx) -> bool {
    let text = h.composer().edit.text.clone();
    if !h.composer().history.open {
        return false;
    }
    keep_recalled_chips(h);
    let caret = text.len();
    let suppressed = if text.is_empty() { None } else { Some(text.clone()) };
    {
        let state = h.composer_mut();
        state.history = CLOSED_COMPOSER_HISTORY;
        state.history_palette_suppress = suppressed;
        state.edit.set_caret(caret);
    }
    h.persist_draft(&text);
    tx.focus(COMPOSER_INPUT_KEY, false);
    true
}

/// Selects a specific entry by `id`, committing it without sending and keeping composer focus.
pub fn pick_history_entry(h: &mut dyn ComposerHost, id: &str, tx: &mut Tx) {
    let entries = h.history_entries();
    let Some(mv) = select_composer_history_entry(&entries, id) else {
        return;
    };
    apply_history_move(h, mv, true, tx);
}

/// Closes history (`Escape`) and restores the draft saved when browsing started, without
/// stopping an active generation.
pub fn escape_history(h: &mut dyn ComposerHost, tx: &mut Tx) -> bool {
    if !h.composer().history.open {
        return false;
    }
    let mv = dismiss_composer_history(&h.composer().history);
    apply_history_move(h, mv, false, tx);
    h.composer_mut().history_palette_suppress = None;
    true
}

/// Detaches transient history browsing (caret movement or blur), keeping the recalled prompt in
/// the draft and persisting it while suppressing `/` and `@` palettes if applicable.
pub fn detach_history(h: &mut dyn ComposerHost) {
    if !h.composer().history.open {
        return;
    }
    keep_recalled_chips(h);
    let text = h.composer().edit.text.clone();
    let suppressed = if text.is_empty() { None } else { Some(text.clone()) };
    {
        let state = h.composer_mut();
        state.history = detach_composer_history();
        state.history_palette_suppress = suppressed;
    }
    h.persist_draft(&text);
}

/// Unwinds transient history browsing if `composer_history_blocked()` became `true`.
pub fn unwind_blocked_history(h: &mut dyn ComposerHost) {
    if h.composer().history.open && h.composer_history_blocked() {
        let mv = dismiss_composer_history(&h.composer().history);
        show_history_move(h, mv);
    }
}

/// Closes history before words from elsewhere join the draft (`closeHistoryForExternalUpdate`):
/// they join what the person wrote, not a message that is only being looked at.
pub fn close_history_for_external_update(h: &mut dyn ComposerHost) {
    if h.composer().history.open {
        let mv = dismiss_composer_history(&h.composer().history);
        show_history_move(h, mv);
    }
}

/// Keeps open history level with the chat: it follows the sent messages when they change, and
/// closes while something else owns the keys. Returns whether anything changed.
pub fn settle_history(h: &mut dyn ComposerHost) -> bool {
    if !h.composer().history.open {
        return false;
    }
    let followed = follow_composer_history(&h.history_entries(), &h.composer().history);
    let mut changed = followed.is_some();
    if let Some(mv) = followed {
        show_history_move(h, mv);
    }
    if h.composer().history.open && h.composer_history_blocked() {
        unwind_blocked_history(h);
        changed = true;
    }
    changed
}

/// Puts a move's text in the box without touching the focus or the saved draft. A sent message is
/// words, as in [`apply_history_move`].
fn show_history_move(h: &mut dyn ComposerHost, mv: HistoryMove) {
    let text = if mv.state.open { recalled(h, &mv).0 } else { mv.text };
    let state = h.composer_mut();
    state.history_palette_suppress = (mv.state.open && !text.is_empty()).then(|| text.clone());
    state.history = mv.state;
    state.edit.replace_text(text);
}

/// The highlighted prompt's message, while it can be changed in a fork (`canForkActiveHistory`).
pub(super) fn forkable_prompt(h: &dyn ComposerHost) -> Option<String> {
    if !h.supports_history_fork() || h.slash_session_blocked_reason().is_some() {
        return None;
    }
    let entries = h.history_entries();
    let highlighted = resolve_composer_history_index(&entries, &h.composer().history)?;
    entries.into_iter().nth(highlighted)?.fork_message_id
}

/// The prompt history popover above the composer (`composer-history-popover.tsx`).
pub fn history_popover<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let state = host.composer();
    if !state.history.open || host.composer_history_blocked() {
        return el();
    }
    let list = HistoryList {
        entries: &host.history_entries(),
        state: &state.history,
        anchor: COMPOSER_KEY,
        composer_width: state.shell_width,
        can_fork: forkable_prompt(host).is_some(),
    };
    history_list_popover(&list, Rc::new(|h: &mut H, id: &str, tx: &mut Tx| pick_history_entry(h, id, tx)), m, p, t)
}

/// `0.35rem`: how far the list fades out at its top and bottom.
const LIST_EDGE_FADE: f32 = 5.6;

/// What [`history_list_popover`] shows, and where.
#[derive(Debug, Clone, Copy)]
pub struct HistoryList<'a> {
    /// The sent messages, oldest first.
    pub entries: &'a [HistoryEntry],
    /// Which one is highlighted.
    pub state: &'a HistoryState,
    /// Key of the composer it opens above.
    pub anchor: &'a str,
    /// The composer's width; 0 while it is not known.
    pub composer_width: f32,
    /// Whether the highlighted message can be changed in a fork.
    pub can_fork: bool,
}

/// Run with the id of the pressed row.
pub type OnPickHistory<S> = Rc<dyn Fn(&mut S, &str, &mut Tx)>;

/// Past prompts oldest first, the highlighted prompt's paired reply in a footer, and a polite
/// announcement. Every composer that recalls sent messages draws this one.
pub fn history_list_popover<S: 'static>(
    list: &HistoryList<'_>,
    on_pick: OnPickHistory<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let HistoryList { entries, state, anchor, composer_width, can_fork } = *list;
    if !state.open || entries.is_empty() {
        return el();
    }
    let active_idx = resolve_composer_history_index(entries, state);
    let active_entry = active_idx.and_then(|idx| entries.get(idx));
    let count = entries.len();

    // `max-h-[min(15rem,34vh)] overflow-y-auto`: the list is its own scroller, so its rows keep
    // their height and the active one can be revealed in it.
    let mut list = col()
        .key(HISTORY_LIST_KEY)
        .role("listbox")
        .label("Message history")
        .w_full()
        .padding(6.0)
        .pr(6.0 + SCROLLBAR_GUTTER)
        .max_h(240.0)
        .scroll(ScrollSpec::default())
        // `mask-image: linear-gradient(… 0.35rem …)`.
        .clip_fade_linear(0.0, LIST_EDGE_FADE, 0.0, LIST_EDGE_FADE);
    for (idx, entry) in entries.iter().enumerate() {
        let on = active_idx == Some(idx);
        let (entry_id, pick) = (entry.id.clone(), Rc::clone(&on_pick));
        // `flex min-h-9 items-center gap-2 rounded-menu px-2.5 py-1.5`, `bg-control` when selected.
        let mut row_el = row()
            .key(history_option_key(&entry.id))
            .role("option")
            .label(entry.prompt_preview.clone())
            .focus_selected(on)
            .items_center()
            .gap(8.0)
            .min_h(36.0)
            .px(10.0)
            .py(6.0)
            .radius(aiden_theme::generated::RADII.menu)
            .fill(if on { p.control } else { aiden_ui::pal::CLEAR })
            .hover_fill(if on { p.control } else { p.list_hover })
            .on_press(move |s: &mut S, tx: &mut Tx| pick(s, &entry_id, tx))
            .child(icon(&lucide::HISTORY, 14.0).color(if on { p.text2 } else { p.text3 }).a11y_hidden())
            .child(text(entry.prompt_preview.clone()).font(t.regular).color(p.text).truncate().min_w(0.0).grow(1.0));
        if let Some(count) = entry.attachment_count.filter(|&n| n > 0) {
            row_el = row_el.child(
                row()
                    .items_center()
                    .gap(2.0)
                    .a11y_hidden()
                    .child(icon(&lucide::PAPERCLIP, 12.0).color(p.text3))
                    .child(text(count.to_string()).font(t.mini).color(p.text3)),
            );
        }
        if let Some(time) = &entry.time_label {
            row_el = row_el.child(text(time.as_str()).font(t.mini).color(p.text3));
        }
        list = list.child(row_el);
    }

    let mut panel = col()
        .key(HISTORY_KEY)
        .radius(aiden_theme::generated::RADII.dialog)
        .fill(p.popover)
        .anchored_fit(anchor.to_owned(), Side::Top, Align::Center, 8.0)
        // Keeps focus (and the caret) in the message box when pressing the list or reply footer.
        .preserve_focus_on_press(true);
    // The corners clip inside the surface: Rune clips an element's own shadow with it.
    let mut body = col().w_full().min_h(0.0).shrink().clip_rounded(aiden_theme::generated::RADII.dialog).child(list);

    if let Some((idx, active)) = active_idx.zip(active_entry) {
        let status = reply_status_label(active.reply_status);
        let mut heading = row()
            .items_center()
            .gap(6.0)
            .min_w(0.0)
            .child(icon(&lucide::CORNER_DOWN_RIGHT, 12.0).color(p.text3).a11y_hidden())
            .child(text(status).font(rune::TextStyle { weight: 500.0, ..t.mini }).color(p.text3).truncate());
        if count > 1 {
            heading = heading.child(text(format!("· {} of {count}", idx + 1)).font(t.mini).color(p.text3));
        }
        let mut top = row().w_full().items_center().justify_between().gap(8.0).child(heading);
        // The key hint hides when the composer is narrow (`max-[520px]:hidden`).
        if !(composer_width > 0.0 && composer_width <= 520.0) {
            let keys = if can_fork {
                "↑↓ browse · ↩ use · ⌥↩ edit in fork · Esc close"
            } else {
                "↑↓ browse · ↩ use · Esc close"
            };
            top = top.child(text(keys).font(t.mini).color(p.text3).a11y_hidden());
        }
        let mut reply_box = col()
            .key(HISTORY_REPLY_KEY)
            .w_full()
            .px(12.0)
            .py(8.0)
            .fill(p.input)
            .border_sides([1.0, 0.0, 0.0, 0.0], p.separator)
            // A press here lands on the footer (not the composer under it) and keeps focus.
            .preserve_focus_on_press(true)
            .on_press(|_s: &mut S, _tx: &mut Tx| {})
            .child(top);
        if let Some(preview) = active.reply_preview.as_deref().filter(|s| !s.is_empty()) {
            reply_box =
                reply_box.child(text(preview.to_owned()).font(t.small).color(p.text2).wrap().max_lines(3).mt(4.0));
        }
        body = body.child(reply_box);
        // Announces selection identity, prompt and status, never the streaming reply text.
        let announcement =
            format!("Message {} of {count}: {}. {status}.", idx + 1, clipped_unicode(&active.prompt_preview, 100));
        panel = panel.child(sr_only(text(announcement).role("status").live_region(LiveRegion::Polite)));
    }

    // `absolute inset-x-3`: 12 px in from each side of the composer.
    let width = composer_width - 24.0;
    if width > 0.0 {
        panel = panel.w(width);
    }
    popup_motion(shadows(panel.child(body), p.elevation.popover), PopupMotion::Popover(Side::Top), m)
}
