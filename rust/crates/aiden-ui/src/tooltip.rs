//! Tooltip timing (`TooltipProvider delayDuration={300} skipDelayDuration={400}`, `ui.tsx`) and
//! the focus-return rule (`isRestoringFocus`, `renderer/lib/focus-return.ts`): a hovered trigger
//! opens after 300 ms; within 400 ms of a close the next one opens at once; keyboard focus opens
//! it immediately, but focus put back by `return_focus` does not.

use aiden_theme::generated::{RADII, TOOLTIP};
use rune::{HelpLook, Side};

use crate::pal::Pal;
use crate::typo::Type;

/// How every `.help` hint of a window looks and waits, as [`crate::components::overlay::tooltip`]:
/// a window's view sets it with `Cx::help_look`, or the system draws its own.
#[must_use]
pub fn help_look(p: &Pal, t: &Type) -> HelpLook {
    HelpLook::system(false)
        .fill(p.popover)
        .ink(p.text)
        .ring(0.0, crate::pal::CLEAR)
        .radius(RADII.menu)
        .padding(10.0, 6.0)
        .font(t.small)
        .max_width(Some(256.0))
        .side(Side::Top)
        .gap(6.0)
        .shadows(p.shadows_for(p.elevation.popover))
        .delay(f64::from(TOOLTIP.delay_ms) / 1_000.0)
        .skip_delay(f64::from(TOOLTIP.skip_delay_ms) / 1_000.0)
        .on_focus(true)
}

/// The provider's shared skip window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TooltipGroup {
    last_close_ms: Option<f64>,
}

impl TooltipGroup {
    fn skips_delay(&self, now_ms: f64) -> bool {
        self.last_close_ms.is_some_and(|t| now_ms - t < f64::from(TOOLTIP.skip_delay_ms))
    }
}

/// One tooltip's open state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TooltipState {
    open: bool,
    opens_at: Option<f64>,
}

impl TooltipState {
    /// Closed.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the tooltip shows.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The pointer entered the trigger.
    pub fn pointer_enter(&mut self, group: &TooltipGroup, now_ms: f64) {
        if self.open {
            return;
        }
        if group.skips_delay(now_ms) {
            self.open = true;
            self.opens_at = None;
        } else {
            self.opens_at = Some(now_ms + f64::from(TOOLTIP.delay_ms));
        }
    }

    /// The pointer left, the trigger blurred, was pressed, or Escape: close.
    pub fn close(&mut self, group: &mut TooltipGroup, now_ms: f64) {
        self.opens_at = None;
        if self.open {
            self.open = false;
            group.last_close_ms = Some(now_ms);
        }
    }

    /// The trigger took focus; `restoring` while `return_focus` moves it there.
    pub fn focus(&mut self, restoring: bool) {
        if !restoring {
            self.open = true;
            self.opens_at = None;
        }
    }

    /// The clock reached `now_ms`.
    pub fn tick(&mut self, now_ms: f64) {
        if self.opens_at.is_some_and(|t| now_ms >= t) {
            self.open = true;
            self.opens_at = None;
        }
    }
}
