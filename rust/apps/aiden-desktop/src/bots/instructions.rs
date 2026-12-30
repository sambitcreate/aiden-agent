//! The editor for a Bot's instructions, in a dialog over the chat
//! (`renderer/main/bots/bot-instructions-editor.tsx`): opened from its Settings and its overview, and
//! from a card's Edit with the text the Bot proposed.

use std::collections::HashMap;

use aiden_bots::memory::format_count;
use aiden_bots::types::BOT_INSTRUCTIONS_CHARS;
use aiden_feature_bots_pages::chat_pane::BotCard;
use aiden_ui::components::field::{Density, Focus, textarea};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, el, row, text};

use crate::app::App;
use crate::hosts::kit;

const KEY: &str = "bot-instructions";

/// The instructions of one Bot while the person edits them.
#[derive(Debug, Clone)]
pub struct InstructionsEdit {
    pub bot_id: String,
    pub bot_name: String,
    /// The card this answers, when the Bot proposed the text.
    pub change_id: Option<String>,
    /// The saved text the person started from.
    base: String,
    pub edit: TextEdit,
    focused: bool,
    /// A kept edit came back.
    restored: bool,
    /// Somebody saved another text meanwhile, which the person has now been shown.
    newer: bool,
    error: Option<String>,
}

/// The editor, and the edits that were closed without Save, by Bot. They come back when it opens
/// again, for as long as the app runs.
#[derive(Default)]
pub struct Instructions {
    pub open: Option<InstructionsEdit>,
    kept: HashMap<String, (String, String)>,
}

/// Opens it with the saved text, or with what the person had typed before.
pub(super) fn open(app: &mut App) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let kept = app.bots_ui.instructions.kept.get(&bot_id).cloned();
    let restored = kept.is_some();
    open_with(app, &bot_id, None, |saved| kept.unwrap_or_else(|| (saved.clone(), saved)));
    if let Some(open) = &mut app.bots_ui.instructions.open {
        open.restored = restored;
    }
}

/// Opens it with the text the Bot proposed on the card `change_id`.
pub(super) fn open_proposed(app: &mut App, bot_id: &str, change_id: String, proposed: String) {
    open_with(app, bot_id, Some(change_id), |saved| (saved, proposed));
}

/// `start` turns the saved text into the text the edit starts from and the words in the field.
fn open_with(app: &mut App, bot_id: &str, change_id: Option<String>, start: impl FnOnce(String) -> (String, String)) {
    let bot = match app.services.bots.get_bot(bot_id) {
        Ok(Some(bot)) => bot,
        Ok(None) => return,
        Err(error) => return app.toast_error_now(&error, None),
    };
    let (base, words) = start(bot.instructions);
    app.bots_ui.instructions.open = Some(InstructionsEdit {
        bot_id: bot_id.to_owned(),
        bot_name: bot.name,
        change_id,
        base,
        edit: TextEdit::new(words),
        focused: false,
        restored: false,
        newer: false,
        error: None,
    });
}

impl Instructions {
    /// Closes it and keeps what was typed for the next time. A card keeps its own proposal.
    pub(super) fn close(&mut self) {
        let Some(edit) = self.open.take().filter(|edit| edit.change_id.is_none()) else { return };
        let typed = edit.edit.text.trim();
        if typed.is_empty() || typed == edit.base.trim() {
            self.kept.remove(&edit.bot_id);
        } else {
            self.kept.insert(edit.bot_id, (edit.base, edit.edit.text.clone()));
        }
    }
}

fn save(app: &mut App) {
    let Some(edit) = app.bots_ui.instructions.open.clone() else { return };
    let words = edit.edit.text.trim().to_owned();
    if words.is_empty() {
        return;
    }
    let mut newer = None;
    let saved = app.services.bots.try_update_bot(&edit.bot_id, |input| {
        if input.instructions.trim() != edit.base.trim() && input.instructions.trim() != words {
            newer = Some(input.instructions.clone());
            return Err(format!("{}’s instructions changed while you were editing.", edit.bot_name));
        }
        input.instructions = words;
        Ok(())
    });
    match saved {
        Ok(bot) => {
            app.bots_ui.instructions.open = None;
            match edit.change_id {
                Some(change_id) => {
                    let card = BotCard::Settings { change_id };
                    app.services.bots.answer_card_async(&edit.bot_id, card, "edited".to_owned());
                }
                None => {
                    app.bots_ui.instructions.kept.remove(&edit.bot_id);
                    app.toast_now(aiden_ui::toast::ToastKind::Success, "Instructions saved", None);
                }
            }
            super::ui::show_saved_bot(app, &bot);
        }
        Err(error) => {
            if let Some(open) = &mut app.bots_ui.instructions.open {
                open.newer = newer.is_some();
                match newer {
                    // Saving again is a choice made with the other text in sight.
                    Some(newer) => {
                        open.base = newer;
                        open.error = None;
                    }
                    None => open.error = Some(error),
                }
            }
        }
    }
    app.sync();
}

fn edited(app: &mut App) -> &mut TextEdit {
    &mut app
        .bots_ui
        .instructions
        .open
        .get_or_insert_with(|| InstructionsEdit {
            bot_id: String::new(),
            bot_name: String::new(),
            change_id: None,
            base: String::new(),
            edit: TextEdit::new(""),
            focused: false,
            restored: false,
            newer: false,
            error: None,
        })
        .edit
}

pub(super) fn view(s: &App) -> Option<El> {
    let open = s.bots_ui.instructions.open.as_ref()?;
    let (p, t, m) = kit(s);
    let state = DialogState::new();
    let units = open.edit.text.encode_utf16().count();
    let too_long = units > BOT_INSTRUCTIONS_CHARS;
    let empty = open.edit.text.trim().is_empty();
    let invalid = empty || too_long;
    let field = textarea::<App>(
        KEY,
        &format!("Instructions for {}", open.bot_name),
        &open.edit,
        edited,
        "What should this Bot do, and how should it talk to you?",
        (invalid || open.error.is_some(), false),
        Density::Default,
        Focus {
            focused: open.focused,
            set: |app: &mut App, on| {
                if let Some(open) = &mut app.bots_ui.instructions.open {
                    open.focused = on;
                }
            },
        },
        &p,
        &t,
    );
    let red = p.status(Tone::Red).ink;
    let (note, ink) = if empty {
        ("Instructions can’t be empty.", red)
    } else if too_long {
        ("These instructions are too long.", red)
    } else if open.restored {
        ("Your unsaved edit is back.", p.text2)
    } else if open.edit.text.trim() != open.base.trim() {
        ("Unsaved changes", p.text2)
    } else {
        ("", p.text2)
    };
    let count = format!("{} / {}", format_count(units), format_count(BOT_INSTRUCTIONS_CHARS));
    let mut body = col().w_full().gap(8.0);
    if open.newer {
        let changed = format!("{}’s instructions changed while you were editing. They are now:", open.bot_name);
        body = body
            .child(
                el().key("bot-instructions-newer").role("alert").child(text(changed).font(t.small).color(red).wrap()),
            )
            .child(text(open.base.clone()).key("bot-instructions-newer-text").font(t.small).color(p.text2).wrap());
    }
    body = body.child(field.min_h((s.viewport().1 / 2.0).min(384.0))).child(
        row()
            .items_center()
            .justify_between()
            .gap(12.0)
            .child(text(note).font(t.small).color(ink))
            .child(text(count).font(t.small).color(p.text3)),
    );
    if let Some(error) = &open.error {
        body = body.child(
            el().key("bot-instructions-error").role("alert").child(text(error.clone()).font(t.small).color(red).wrap()),
        );
    }
    let footer = dialog_footer(
        DialogActions {
            key: KEY,
            cancel_label: None,
            confirm_label: Some(if open.newer { "Save anyway" } else { "Save" }),
            confirm_hidden: false,
            confirm_disabled: invalid,
            confirm_destructive: false,
            on_cancel: Box::new(|app: &mut App, _: &mut Tx| app.bots_ui.instructions.close()),
            on_confirm: Box::new(|app: &mut App, _: &mut Tx| save(app)),
        },
        &state,
        &p,
        &t,
    );
    let description = format!("{}’s personality and how it should help. Memory is separate.", open.bot_name);
    Some(dialog(
        DialogFrame {
            key: "bot-instructions-dialog",
            title: "Instructions",
            description: Some(&description),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        body,
        Some(footer),
        |app: &mut App, _: &mut Tx| app.bots_ui.instructions.close(),
        &m,
        &p,
        &t,
    ))
}
