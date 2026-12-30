//! The menu of a finished message (`DelegatedForkContextMenu`): Copy and Quote for text selected in it,
//! and its forks.

use std::rc::Rc;

use aiden_markdown::MarkdownTheme;
use aiden_protocol::ChatRole;
use aiden_transcript_core::effects::{ForkPosition, TranscriptEffect};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use rune::{El, Tx};

use super::RowSlot;
use crate::bubble::ForkOffer;
use crate::host::TranscriptHost;
use crate::selection_quote::{QUOTE_TOOLBAR_KEY, QuoteButton, selected_in};
use crate::ui::{ForkContextMenu, ForkMenuTarget};

/// The message fork context menu's key (`MessageForkContextMenu`).
pub const FORK_CONTEXT_MENU_KEY: &str = "message-fork-context-menu";

/// `ForkMenuContent`: Copy and Quote for selected text, a line, and the forks.
fn message_menu_entries(ctx: &ForkContextMenu, fork_disabled: bool) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    if ctx.selected.is_some() {
        entries.push(MenuEntry::Item(MenuItem::new("copy", "Copy").icon(&aiden_icons::lucide::COPY)));
        entries.push(MenuEntry::Item(MenuItem::new("quote", crate::strings::QUOTE).icon(&aiden_icons::QUOTE)));
    }
    let Some(fork) = &ctx.fork else { return entries };
    if !entries.is_empty() {
        entries.push(MenuEntry::Separator);
    }
    let (label, summary_label, glyph) = match fork.position {
        ForkPosition::At => (crate::strings::FORK_FROM_HERE, "Fork with summary…", &aiden_icons::lucide::GIT_FORK),
        ForkPosition::Before => {
            (crate::strings::EDIT_IN_FORK, "Edit in fork with summary…", &aiden_icons::lucide::SQUARE_PEN)
        }
    };
    entries.push(MenuEntry::Item(MenuItem::new("fork", label).icon(glyph).disabled(fork_disabled)));
    if fork.can_summarize {
        let summary = MenuItem::new("fork-with-summary", summary_label).icon(&aiden_icons::lucide::LIST_COLLAPSE);
        entries.push(MenuEntry::Item(summary.disabled(fork_disabled)));
    }
    entries
}

/// Renders the right-click / Shift+F10 context menu for a settled message (`DelegatedForkContextMenu`).
pub(super) fn overlay<H: TranscriptHost + 'static>(host: &H, theme: &MarkdownTheme) -> Option<El> {
    let ctx = host.transcript_ui().fork_context_menu.clone()?;
    let disabled = host.transcript().fork_busy_reason.is_some();
    let entries = message_menu_entries(&ctx, disabled);
    let (selected, fork) = (ctx.selected, ctx.fork);
    let motion = aiden_ui::Motion::new(host.reduced_motion());
    let handlers = MenuHandlers {
        select: Rc::new(move |h: &mut H, id: &str, tx: &mut Tx| {
            h.transcript_ui_mut().fork_context_menu = None;
            let chat_id = h.transcript().chat_id.clone();
            match (id, &selected, &fork) {
                ("copy", Some(selected), _) => {
                    h.transcript_effect(TranscriptEffect::CopyText(selected.text.clone()), tx);
                }
                ("quote", Some(selected), _) => crate::selection_quote::deliver(h, selected.clone(), tx),
                ("fork", _, Some(ForkMenuTarget { message_id, position, .. })) => h.transcript_effect(
                    TranscriptEffect::Fork { chat_id, message_id: message_id.clone(), position: *position },
                    tx,
                ),
                ("fork-with-summary", _, Some(ForkMenuTarget { message_id, position, .. })) => h.transcript_effect(
                    TranscriptEffect::ForkWithSummary { chat_id, message_id: message_id.clone(), position: *position },
                    tx,
                ),
                _ => {}
            }
        }),
        highlight: Rc::new(|h: &mut H, row: Option<usize>| {
            if let Some(m) = &mut h.transcript_ui_mut().fork_context_menu {
                m.highlighted = row;
            }
        }),
        dismiss: Box::new(|h: &mut H, _tx: &mut Tx| {
            h.transcript_ui_mut().fork_context_menu = None;
        }),
    };
    let list = menu(
        FORK_CONTEXT_MENU_KEY,
        &ctx.anchor_key,
        &entries,
        ctx.highlighted,
        handlers,
        &motion,
        &theme.pal,
        &theme.ty,
    );
    Some(list.keeps_text_selection())
}

/// Opens the menu of the message with the selected text beside its Quote button, from the keyboard.
pub(crate) fn open_selected_text_menu<H: TranscriptHost>(h: &mut H, tx: &mut Tx) -> bool {
    let Some(row_key) = h.transcript_ui().selected_quote.as_ref().map(|selected| selected.row_key.clone()) else {
        return false;
    };
    let Some(selected) = selected_in(h, &row_key, tx) else { return false };
    let snap = h.transcript();
    let (plan, _) = crate::stamp_cache::plan_rows_cached(snap, super::resolved_live_timeline(h), h.transcript_ui());
    let summary_first_user =
        snap.can_fork_with_summary.then(|| snap.messages.iter().position(|m| m.role == ChatRole::User));
    let offer = plan.rows.iter().find_map(|slot| match slot {
        RowSlot::Message { index, key } if *key == row_key => {
            super::fork_offer(snap, *index, snap.messages.get(*index)?, summary_first_user)
        }
        _ => None,
    });
    let ui = h.transcript_ui_mut();
    if let Some(selected) = &mut ui.selected_quote {
        selected.button = QuoteButton::Shown;
    }
    ui.fork_context_menu = Some(ForkContextMenu {
        selected: Some(selected),
        fork: offer.as_ref().map(ForkOffer::menu_target),
        anchor_key: QUOTE_TOOLBAR_KEY.to_owned(),
        x: 0.0,
        y: 0.0,
        highlighted: Some(0),
    });
    tx.focus(FORK_CONTEXT_MENU_KEY, false);
    true
}
