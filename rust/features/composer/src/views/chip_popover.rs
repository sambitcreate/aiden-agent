//! The card a review comment or quote chip opens (`Popover` in `review-comment-chip.tsx` and
//! `quote-chip.tsx`): one at a time, on a click or while the pointer rests on its chip.

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{PopupMotion, popup_motion};
use aiden_ui::{Motion, Pal, Type};
use rune::{Align, El, ScrollSpec, Side, TextStyle, Tx, col, icon, row};

use super::shadows;
use super::shell::COMPOSER_INPUT_KEY;
use crate::ComposerHost;

/// `REVIEW_COMMENT_POPOVER_OPEN_DELAY_MS`: the card opens after the pointer rested this long.
pub const CHIP_POPOVER_OPEN_DELAY_MS: i64 = 250;
/// `REVIEW_COMMENT_POPOVER_CLOSE_DELAY_MS`: a card nobody clicked closes this long after the
/// pointer left.
pub const CHIP_POPOVER_CLOSE_DELAY_MS: i64 = 140;
/// `copyTimerRef`: how long the copy button says "Copied".
const COPIED_MS: i64 = 1500;

/// Which chip's card is open, and the timers that open and close it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChipPopover {
    /// The key of the chip whose card is open.
    open: Option<String>,
    /// A click opened it, so it stays when the pointer leaves.
    pinned: bool,
    /// The chip under the pointer, and when its card opens (ms).
    opens_at: Option<(String, i64)>,
    /// When a card nobody clicked closes (ms).
    closes_at: Option<i64>,
    /// Until when the copy button says "Copied" (ms).
    copied_until: Option<i64>,
}

/// How a chip's card stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OpenCard {
    pub pinned: bool,
    pub copied: bool,
}

impl ChipPopover {
    /// This state at `now`, with the timers that are due.
    fn at(&self, now: i64) -> Self {
        let mut next = self.clone();
        if let Some((chip, _)) = next.opens_at.take_if(|(_, at)| now >= *at) {
            next.open(&chip, false);
        }
        if next.closes_at.take_if(|at| now >= *at).is_some() && !next.pinned {
            next.close();
        }
        next.copied_until.take_if(|at| now >= *at);
        next
    }

    fn settle(&mut self, now: i64) {
        *self = self.at(now);
    }

    fn stop_timers(&mut self) {
        self.opens_at = None;
        self.closes_at = None;
    }

    fn open(&mut self, chip: &str, pin: bool) {
        self.stop_timers();
        if self.open.as_deref() != Some(chip) {
            self.open = Some(chip.to_owned());
            self.pinned = false;
            self.copied_until = None;
        }
        self.pinned |= pin;
    }

    /// Closes the open card.
    pub fn close(&mut self) {
        *self = Self::default();
    }

    /// The card of `chip` at `now`, if it is open.
    pub(super) fn card(&self, chip: &str, now: i64) -> Option<OpenCard> {
        let state = self.at(now);
        (state.open.as_deref() == Some(chip))
            .then_some(OpenCard { pinned: state.pinned, copied: state.copied_until.is_some() })
    }
}

fn wake(tx: &mut Tx, ms: i64) {
    tx.wake_after(std::time::Duration::from_millis(ms.unsigned_abs()));
}

/// A click on a chip: opens its card to stay, or closes the one that stays (`togglePin`).
pub(super) fn toggle<H: ComposerHost>(h: &mut H, chip: &str) {
    let now = h.now_ms();
    let popover = &mut h.composer_mut().chip_popover;
    popover.settle(now);
    if popover.pinned && popover.open.as_deref() == Some(chip) {
        popover.close();
    } else {
        popover.open(chip, true);
    }
}

/// The pointer came to a chip or left it (`scheduleHoverOpen`, `scheduleHoverClose`).
pub(super) fn hover_chip<H: ComposerHost>(h: &mut H, chip: &str, inside: bool, tx: &mut Tx) {
    if !inside {
        return leave(h, tx);
    }
    let now = h.now_ms();
    let popover = &mut h.composer_mut().chip_popover;
    popover.settle(now);
    popover.stop_timers();
    if popover.open.is_none() || (popover.open.as_deref() != Some(chip) && !popover.pinned) {
        popover.opens_at = Some((chip.to_owned(), now + CHIP_POPOVER_OPEN_DELAY_MS));
        wake(tx, CHIP_POPOVER_OPEN_DELAY_MS);
    }
}

fn leave<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    let now = h.now_ms();
    let popover = &mut h.composer_mut().chip_popover;
    popover.settle(now);
    popover.stop_timers();
    if popover.open.is_some() && !popover.pinned {
        popover.closes_at = Some(now + CHIP_POPOVER_CLOSE_DELAY_MS);
        wake(tx, CHIP_POPOVER_CLOSE_DELAY_MS);
    }
}

/// The chip's `X`.
pub(super) fn remove_button<H: ComposerHost + 'static>(
    key: String,
    label: String,
    disabled: bool,
    remove: impl Fn(&mut H) + 'static,
    p: &Pal,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(!disabled)
        .aria_disabled(disabled)
        .press_on_return()
        .w(32.0)
        .h(32.0)
        .items_center()
        .justify_center()
        .radius(aiden_theme::generated::RADII.control)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .opacity(if disabled { 0.45 } else { 1.0 })
        .child(icon(&lucide::X, 14.0).color(p.text3).a11y_hidden())
        .on_press(move |h: &mut H, tx: &mut Tx| {
            if h.composer().sending {
                return;
            }
            h.composer_mut().chip_popover.close();
            remove(h);
            // The button that had the focus is gone.
            tx.focus(COMPOSER_INPUT_KEY, false);
        })
}

/// What the copy button of a card copies, and what it says.
pub(super) struct CopyButton {
    pub payload: String,
    pub label: &'static str,
    pub copied_label: &'static str,
    pub help: &'static str,
    pub failed: &'static str,
}

/// The card's copy button: "Copied" for a moment, and the card stays open.
pub(super) fn copy_button<H: ComposerHost + 'static>(
    chip: &str,
    card: OpenCard,
    copy: CopyButton,
    p: &Pal,
    t: &Type,
) -> El {
    let CopyButton { payload, label, copied_label, help, failed } = copy;
    let pressed = chip.to_owned();
    Button::<H>::new(format!("{chip}-copy"), if card.copied { copied_label } else { label })
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(if card.copied { &lucide::CHECK } else { &lucide::COPY })
        .icon_only()
        .on_press(move |h: &mut H, tx: &mut Tx| {
            let now = h.now_ms();
            let popover = &mut h.composer_mut().chip_popover;
            popover.settle(now);
            popover.open(&pressed, true);
            popover.copied_until = Some(now + COPIED_MS);
            wake(tx, COPIED_MS);
            tx.copy_then(payload.clone(), move |h: &mut H, result, _: &mut Tx| {
                if result.is_err() {
                    h.composer_mut().chip_popover.copied_until = None;
                    h.toast_error(failed, None);
                }
            });
        })
        .build(p, t)
        .help(if card.copied { "Copied" } else { help })
}

/// The card's place and size.
pub(super) struct CardFrame<'a> {
    pub chip: &'a str,
    pub trigger: String,
    pub label: String,
    pub width: f32,
    pub max_height: f32,
}

/// The card above `chip`. One that stays closes on Escape and on a click beside it; one shown while
/// the pointer rests on the chip leaves the keyboard where it is.
pub(super) fn card_frame<H: ComposerHost + 'static>(
    frame: CardFrame<'_>,
    pinned: bool,
    m: &Motion,
    p: &Pal,
) -> impl FnOnce(El) -> El {
    let CardFrame { chip, trigger, label, width, max_height } = frame;
    let mut card = col()
        .key(format!("{chip}-popover"))
        .role("dialog")
        .label(label)
        .w(width)
        .max_h(max_height)
        .radius(aiden_theme::generated::RADII.popover)
        .fill(p.popover)
        .anchored_fit(chip.to_owned(), Side::Top, Align::Start, 8.0)
        .preserve_focus_on_press(!pinned)
        .on_hover_change(|h: &mut H, inside: bool, tx: &mut Tx| {
            if inside {
                let now = h.now_ms();
                let popover = &mut h.composer_mut().chip_popover;
                popover.settle(now);
                popover.stop_timers();
            } else {
                leave(h, tx);
            }
        });
    if pinned {
        card = card.modal_tx(true, move |h: &mut H, tx: &mut Tx| {
            h.composer_mut().chip_popover.close();
            if tx.by_keys() {
                tx.return_focus(&trigger, true);
            }
        });
    }
    let card = shadows(card, p.elevation.popover);
    let m = *m;
    move |content| popup_motion(card.child(content.min_h(0.0).shrink()), PopupMotion::Popover(Side::Top), &m)
}

/// A scrolling part of a card. It gives way when the window has less room for the card.
pub(super) fn scrolling(max_height: f32) -> El {
    col().w_full().min_h(0.0).shrink().max_h(max_height).scroll(ScrollSpec::default())
}

pub(super) fn mono(base: TextStyle, t: &Type) -> TextStyle {
    TextStyle { size: base.size, line_height: base.line_height, ..t.code }
}
