//! Post-upgrade *What's New* modal (`W3-3`).
//!
//! Renders compile-time bundled release highlights inside Aiden's standard [`DialogSize::Default`]
//! dialog (zero extra HTTP requests). Dismissed via the primary button, outside click, `Esc`, or
//! `Enter` — persisting `lastSeenWhatsNewVersion` so it appears at most once per version bump.

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Variant};
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::layers::LayerStack;
use aiden_updater::WhatsNewNotes;
use rune::{El, Key, Tx, col, el, row, text};

use crate::Look;

/// Root element key for the post-upgrade *What's New* modal.
pub const DIALOG_KEY: &str = "whats-new-dialog";
/// Primary dismiss button key ("Got it").
pub const DISMISS_BUTTON_KEY: &str = "whats-new-dismiss";

/// Transient modal state for the post-upgrade *What's New* dialog (stored inside `SettingsUi`).
#[derive(Debug, Clone, Default)]
pub struct WhatsNewUi {
    pub open: bool,
    pub notes: Option<&'static WhatsNewNotes>,
    pub dialog: DialogState,
    /// Whether this session has already evaluated/seeded `lastSeenWhatsNewVersion` once
    /// onboarding is no longer open (avoids repeated disk reads in `sync`).
    pub baseline_checked: bool,
}

impl WhatsNewUi {
    /// Opens the modal for `notes`, registering it on `layers`.
    pub fn open(&mut self, notes: &'static WhatsNewNotes, layers: &mut LayerStack) {
        self.open = true;
        self.notes = Some(notes);
        self.dialog.open(layers, None);
    }

    /// Closes the modal and releases its layer.
    pub fn close(&mut self, layers: &mut LayerStack) {
        self.open = false;
        self.dialog.close(layers);
    }

    /// Version currently displayed (or last opened) by the dialog.
    pub fn active_version(&self) -> Option<&'static str> {
        self.notes.map(|n| n.version)
    }
}

/// Renders the *What's New* modal when `ui.open` is true and bundled notes are loaded.
pub fn view<S: 'static>(
    ui: &WhatsNewUi,
    viewport: (f32, f32),
    dismiss: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    look: &Look,
) -> Option<El> {
    if !ui.open {
        return None;
    }
    let notes = ui.notes?;
    let p = &look.p;
    let t = &look.t;

    let mut list = col().key("whats-new-highlights").w_full().gap(10.0);
    for (idx, item) in notes.highlights.iter().enumerate() {
        let dot = el().w(6.0).h(6.0).mt(7.0).radius(RADII.pill).fill(p.accent).a11y_hidden();
        let line = row()
            .key(format!("whats-new-item-{idx}"))
            .w_full()
            .items_start()
            .gap(10.0)
            .child(dot)
            .child(text((*item).to_owned()).font(t.regular).color(p.text).wrap().grow(1.0).min_w(0.0));
        list = list.child(line);
    }

    let dismiss_btn = dismiss.clone();
    let footer = Button::<S>::new(DISMISS_BUTTON_KEY, "Got it")
        .variant(Variant::Accent)
        .on_press(move |s: &mut S, tx: &mut Tx| dismiss_btn(s, tx))
        .build(p, t);

    let dismiss_key = dismiss.clone();
    let dlg = dialog(
        DialogFrame {
            key: DIALOG_KEY,
            title: notes.title,
            description: Some(notes.summary),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &ui.dialog,
        list,
        Some(footer),
        dismiss,
        &look.m,
        p,
        t,
    )
    .on_key(move |s: &mut S, ev, tx| {
        if matches!(ev.key, Key::Escape | Key::Enter) {
            dismiss_key(s, tx);
            true
        } else {
            false
        }
    });
    Some(dlg)
}

#[cfg(test)]
mod tests {
    use aiden_ui::layers::LayerStack;
    use aiden_updater::bundled_notes_for_version;

    use super::WhatsNewUi;

    #[test]
    fn open_and_close_tracks_notes_and_layer_stack() {
        let notes = bundled_notes_for_version("0.72.0").expect("bundled notes for 0.72.0");
        let mut layers = LayerStack::default();
        let mut ui = WhatsNewUi::default();
        assert!(!ui.open);
        assert_eq!(ui.active_version(), None);

        ui.open(notes, &mut layers);
        assert!(ui.open);
        assert_eq!(ui.active_version(), Some("0.72.0"));
        assert!(ui.dialog.open);

        ui.close(&mut layers);
        assert!(!ui.open);
        assert!(!ui.dialog.open);
        assert_eq!(ui.active_version(), Some("0.72.0"));
    }
}
