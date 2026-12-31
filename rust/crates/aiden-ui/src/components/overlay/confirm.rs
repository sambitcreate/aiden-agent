//! A dialog's confirm action (`ui-overlays.tsx`'s `useConfirmGuard`): it runs once at a time, keeps
//! the dialog open while it runs, and a failure stands inside the dialog. Also `submitOnEnter` and
//! the words that say why the confirm button is off.

use rune::{El, Tx, row, text};

use super::{DialogActions, DialogState, dialog_footer_buttons};
use crate::components::Handler;
use crate::dialog_enter::{DialogEnterTarget, should_submit_dialog_on_enter};
use crate::pal::{Pal, Tone};
use crate::typo::Type;

/// What a failure without a message of its own says (`useConfirmGuard`'s fallback).
pub const CONFIRM_FALLBACK_ERROR: &str = "Something went wrong. Try again.";

impl DialogState {
    /// Starts the confirm action: the dialog can't be closed or confirmed again until
    /// [`Self::confirm_failed`] or the caller closes it. False while one already runs.
    pub fn begin_confirm(&mut self) -> bool {
        if self.busy {
            return false;
        }
        self.busy = true;
        self.error = None;
        true
    }

    /// What the confirm button says: `running` while its action runs, "Try again" after a failure.
    pub fn confirm_label<'a>(&self, label: &'a str, running: &'a str) -> &'a str {
        if self.busy {
            running
        } else if self.error.is_some() {
            "Try again"
        } else {
            label
        }
    }

    /// The confirm action failed: the dialog stays open, says so and can be confirmed again.
    pub fn confirm_failed(&mut self, message: &str) {
        self.busy = false;
        self.error = Some(if message.trim().is_empty() { CONFIRM_FALLBACK_ERROR } else { message }.to_owned());
    }
}

/// The key of the confirm failure of the dialog `key`.
pub fn confirm_error_key(key: &str) -> String {
    format!("{key}-confirm-error")
}

/// The confirm failure, above the footer (`role="alert"`, so it is read out).
pub(super) fn confirm_error(key: &str, state: &DialogState, p: &Pal, t: &Type) -> Option<El> {
    let error = state.error.as_ref()?;
    Some(
        text(error.clone())
            .key(confirm_error_key(key))
            .role("alert")
            .font(t.small)
            .color(p.status(Tone::Red).ink)
            .mt(12.0)
            .wrap(),
    )
}

/// `submitOnEnter`: what Enter runs in a dialog. Pass it to [`super::dialog_submitting`] only while
/// the confirm button is on.
pub struct SubmitOnEnter<S> {
    /// The focused text fields that keep a plain Enter: multi-line text, and a field that picks
    /// from a list. Cmd or Ctrl+Enter submits from those too.
    keeps_enter: fn(&str) -> bool,
    run: Handler<S>,
}

impl<S: 'static> SubmitOnEnter<S> {
    /// Every text field of the dialog has one line.
    pub fn new(run: impl Fn(&mut S, &mut Tx) + 'static) -> Self {
        Self { keeps_enter: |_| false, run: Box::new(run) }
    }

    /// The text fields for which `keeps_enter` holds keep a plain Enter.
    pub fn except(run: impl Fn(&mut S, &mut Tx) + 'static, keeps_enter: fn(&str) -> bool) -> Self {
        Self { keeps_enter, run: Box::new(run) }
    }

    /// Hears Enter before the field or button that has focus, by `shouldSubmitDialogOnEnter`. An
    /// input method keeps its own Enter: the key never arrives here while it composes.
    pub(super) fn attach(self, content: El) -> El {
        let Self { keeps_enter, run } = self;
        content.on_key_preview(move |s: &mut S, ev, tx: &mut Tx| {
            let one_line = tx.text_focused() && tx.focused().is_some_and(|key| !keeps_enter(key));
            let target = if one_line { DialogEnterTarget::TextField } else { DialogEnterTarget::Other };
            if !should_submit_dialog_on_enter(ev, false, target) {
                return false;
            }
            // A held Return submits once.
            if !tx.key_repeat() {
                run(s, tx);
            }
            true
        })
    }
}

/// The key of the words that say why the confirm button of the dialog `key` is off.
pub fn confirm_reason_key(key: &str) -> String {
    format!("{key}-confirm-reason")
}

/// [`super::dialog_footer`] with `confirmDisabledReason`: while the confirm button is off, `reason`
/// stands across from the buttons and is read with the button.
pub fn dialog_footer_explained<S: 'static>(
    actions: DialogActions<'_, S>,
    reason: Option<&str>,
    state: &DialogState,
    p: &Pal,
    t: &Type,
) -> El {
    let shown = reason.filter(|_| actions.confirm_disabled && !actions.confirm_hidden);
    let key = confirm_reason_key(actions.key);
    let buttons = dialog_footer_buttons(actions, shown.map(|_| key.clone()), state, p, t);
    let Some(reason) = shown else { return buttons };
    row()
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(12.0)
        .child(text(reason.to_owned()).key(key).font(t.small).color(p.text2).w(0.0).grow(1.0).min_w(0.0).wrap())
        .child(buttons)
}
