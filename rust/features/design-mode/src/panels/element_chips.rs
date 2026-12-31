//! `DesignElementChips` (`renderer/design/design-element-chips.tsx`).
//!
//! Renders all 11 chip kinds from `aiden_design_core::element_chips` backed by the shared
//! [`crate::canvas_core::element_chip_store::ElementChipStore`] with semantic soft fills,
//! exact Lucide icons, tooltip details (`label · detail`), keyboard Backspace/Delete removal,
//! polite live announcements, and focus return to the next/previous chip or composer.

use aiden_design_core::element_chips::{DesignChip, HandoffReadyState, design_chip_detail, design_chip_labels};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::ShapeExt as _;
use aiden_ui::focus::FocusExt;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Icon, Key, KeyEvent, LiveRegion, Tx, col, el, icon, row, text};

pub use crate::canvas_core::element_chip_store::{AddChipOutcome, ElementChipStore};

/// Key of the chip list (`role="list"`, `label="Design elements for Aiden"`).
pub const ELEMENT_CHIPS_LIST_KEY: &str = "design-element-chips-list";
/// Key of the polite live announcement status element.
pub const ELEMENT_CHIPS_STATUS_KEY: &str = "design-element-chips-status";

/// Key of chip listitem `id`.
#[must_use]
pub fn element_chip_item_key(id: &str) -> String {
    format!("design-element-chip-item-{id}")
}

/// Key of the remove button for chip `id`.
#[must_use]
pub fn element_chip_remove_key(id: &str) -> String {
    format!("design-element-chip-remove-{id}")
}

/// Semantic surface tone for a design chip (no decorative border).
#[must_use]
pub fn chip_surface_tone(chip: &DesignChip) -> Tone {
    match chip {
        DesignChip::Error(_) => Tone::Red,
        DesignChip::Drift(_) | DesignChip::Consistency(_) => Tone::Warning,
        DesignChip::Handoff(h) => match h.ready_state {
            HandoffReadyState::Ready => Tone::Green,
            HandoffReadyState::Stale => Tone::Warning,
            HandoffReadyState::Draft => Tone::Accent,
        },
        DesignChip::Element(_)
        | DesignChip::TextEdit(_)
        | DesignChip::Token(_)
        | DesignChip::Draft(_)
        | DesignChip::Directions(_)
        | DesignChip::Adopt(_)
        | DesignChip::Components(_) => Tone::Accent,
    }
}

/// Leading icon and ink for a design chip.
#[must_use]
pub fn chip_icon(chip: &DesignChip, p: &Pal) -> (&'static Icon, rune::Color) {
    match chip {
        DesignChip::Error(_) => (&lucide::TRIANGLE_ALERT, p.status(Tone::Red).ink),
        DesignChip::TextEdit(_) => (&lucide::TYPE, p.accent_text),
        DesignChip::Drift(_) | DesignChip::Consistency(_) => (&lucide::RULER, p.status(Tone::Warning).ink),
        DesignChip::Token(_) => (&lucide::PALETTE, p.accent_text),
        DesignChip::Draft(_) => (&lucide::FILE_PLUS, p.accent_text),
        DesignChip::Directions(_) => (&lucide::SPLIT, p.accent_text),
        DesignChip::Adopt(_) => (&lucide::MERGE, p.accent_text),
        DesignChip::Components(_) => (&lucide::COMPONENT, p.accent_text),
        DesignChip::Handoff(h) => {
            let color = match h.ready_state {
                HandoffReadyState::Ready => p.status(Tone::Green).ink,
                HandoffReadyState::Stale => p.status(Tone::Warning).ink,
                HandoffReadyState::Draft => p.accent_text,
            };
            (&lucide::GIT_PULL_REQUEST, color)
        }
        DesignChip::Element(_) => (&lucide::SCAN_SEARCH, p.accent_text),
    }
}

/// Chip kind string matching `data-chip-kind`.
#[must_use]
pub fn chip_kind_name(chip: &DesignChip) -> &'static str {
    match chip {
        DesignChip::Element(_) => "element",
        DesignChip::Error(_) => "error",
        DesignChip::TextEdit(_) => "text-edit",
        DesignChip::Drift(_) => "drift",
        DesignChip::Consistency(_) => "consistency",
        DesignChip::Token(_) => "token",
        DesignChip::Draft(_) => "draft",
        DesignChip::Directions(_) => "directions",
        DesignChip::Adopt(_) => "adopt",
        DesignChip::Components(_) => "components",
        DesignChip::Handoff(_) => "handoff",
    }
}

/// Full tooltip string (`[label, detail].filter(Boolean).join(" · ")`).
#[must_use]
pub fn chip_tooltip(label: &str, chip: &DesignChip) -> String {
    let detail = design_chip_detail(chip);
    if detail.is_empty() {
        label.to_owned()
    } else if label.is_empty() {
        detail
    } else {
        format!("{label} · {detail}")
    }
}

/// State owned by the host for [`design_element_chips_view`].
#[derive(Clone)]
pub struct DesignElementChipsState {
    pub chat_id: String,
    pub disabled: bool,
    pub store: ElementChipStore,
    pub announcement: String,
}

impl DesignElementChipsState {
    /// Creates state backed by a fresh [`ElementChipStore`].
    #[must_use]
    pub fn new(chat_id: impl Into<String>) -> Self {
        Self::with_store(chat_id, ElementChipStore::new())
    }

    /// Creates state backed by a shared per-canvas [`ElementChipStore`] handle.
    #[must_use]
    pub fn with_store(chat_id: impl Into<String>, store: ElementChipStore) -> Self {
        Self { chat_id: chat_id.into(), disabled: false, store, announcement: String::new() }
    }

    /// Remove chip at `index`, update polite announcement, and return the next remove button key
    /// (or `None` when the last chip was removed so focus returns to the composer).
    pub fn remove_at(&mut self, index: usize) -> Option<String> {
        let chips = self.store.peek(&self.chat_id).map(|p| p.chips).unwrap_or_default();
        let labels = design_chip_labels(&chips);
        let chip_id = chips.get(index)?.id().to_owned();
        let label = labels.get(index).cloned().unwrap_or_default();
        self.store.remove(&self.chat_id, &chip_id);
        let msg = format!("Removed {label}");
        self.announcement = if self.announcement == msg { format!("{msg}\u{00a0}") } else { msg };
        let remaining = self.store.peek(&self.chat_id).map(|p| p.chips).unwrap_or_default();
        if remaining.is_empty() {
            None
        } else {
            let next_idx = index.min(remaining.len() - 1);
            Some(element_chip_remove_key(remaining[next_idx].id()))
        }
    }
}

/// Hooks for [`design_element_chips_view`].
pub struct DesignElementChipsHooks<S> {
    pub state: fn(&S) -> &DesignElementChipsState,
    pub state_mut: fn(&mut S) -> &mut DesignElementChipsState,
    pub on_focus_composer: fn(&mut S, &mut Tx),
}

fn remove_chip_and_focus<S: 'static>(
    host: &mut S,
    state_mut: fn(&mut S) -> &mut DesignElementChipsState,
    on_focus_composer: fn(&mut S, &mut Tx),
    index: usize,
    tx: &mut Tx,
) {
    let next_focus = state_mut(host).remove_at(index);
    match next_focus {
        Some(key) => tx.focus(key, true),
        None => on_focus_composer(host, tx),
    }
}

/// Build the Rune `El` for `DesignElementChips`.
pub fn design_element_chips_view<S: 'static>(host: &S, hooks: DesignElementChipsHooks<S>, p: &Pal, t: &Type) -> El {
    let st = (hooks.state)(host);
    let state_mut = hooks.state_mut;
    let on_focus_composer = hooks.on_focus_composer;
    let chips = st.store.peek(&st.chat_id).map(|p| p.chips).unwrap_or_default();
    let disabled = st.disabled;

    let mut root = col().key("design-element-chips-root").w_full();

    if !chips.is_empty() {
        let labels = design_chip_labels(&chips);
        let mut list = row()
            .key(ELEMENT_CHIPS_LIST_KEY)
            .role("list")
            .label("Design elements for Aiden")
            .w_full()
            .flex_wrap()
            .gap(8.0)
            .px(6.0)
            .mb(6.0);

        for (index, chip) in chips.iter().enumerate() {
            let label = labels.get(index).cloned().unwrap_or_default();
            let tooltip = chip_tooltip(&label, chip);
            let tone = chip_surface_tone(chip);
            let surface = p.status(tone).surface;
            let (glyph, glyph_color) = chip_icon(chip, p);
            let remove_label = format!("Remove {label}");

            let mut remove_btn = el()
                .key(element_chip_remove_key(chip.id()))
                .role("button")
                .label(remove_label)
                .size(40.0, 40.0)
                .items_center()
                .justify_center()
                .button_shape()
                .hover_fill(p.list_hover)
                .focus_fill(p.list_selection)
                .focus_default(p)
                .child(icon(glyph_x(), 14.0).color(p.text3).a11y_hidden());

            if disabled {
                remove_btn = remove_btn.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
            } else {
                remove_btn = remove_btn
                    .focusable(true)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        remove_chip_and_focus(s, state_mut, on_focus_composer, index, tx);
                    })
                    .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                        if matches!(ev.key, Key::Backspace | Key::Delete)
                            && !ev.mods.cmd
                            && !ev.mods.ctrl
                            && !ev.mods.alt
                        {
                            remove_chip_and_focus(s, state_mut, on_focus_composer, index, tx);
                            return true;
                        }
                        false
                    });
            }

            let item = row()
                .key(element_chip_item_key(chip.id()))
                .role("listitem")
                .label(label.clone())
                .help(tooltip)
                .min_h(40.0)
                .items_center()
                .gap(6.0)
                .pl(8.0)
                .radius(RADII.control)
                .fill(surface)
                .child(icon(glyph, 14.0).color(glyph_color).a11y_hidden())
                .child(text(label).font(t.small_strong).color(p.text).max_w(256.0).truncate().min_w(0.0))
                .child(remove_btn);
            list = list.child(item);
        }
        root = root.child(list);
    }

    let status = text(st.announcement.clone())
        .key(ELEMENT_CHIPS_STATUS_KEY)
        .role("status")
        .live_region(LiveRegion::Polite)
        .size(0.0, 0.0)
        .font(t.small)
        .color(p.text2);

    root.child(status)
}

fn glyph_x() -> &'static Icon {
    &lucide::X
}
