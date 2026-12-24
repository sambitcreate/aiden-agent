//! Ports renderer/components/ui-info-hint.tsx (`InfoHint`'s open, pin, timer and focus rules)
//!
//! A small ⓘ button that explains one thing. It opens on hover after 250 ms and on keyboard
//! focus without taking focus; click, Enter or Space pins it until the next press, Escape, blur
//! or an outside press. Hiding while focus is inside the text hands focus back to the button.

/// Pointer rest before a hovered hint opens.
pub const OPEN_DELAY_MS: f64 = 250.0;
/// Grace before a left, unpinned hint closes (`#1133`: 300 ms).
pub const CLOSE_DELAY_MS: f64 = 300.0;

/// Where keyboard focus is, as far as the hint cares.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HintFocus {
    /// On the ⓘ button.
    Trigger,
    /// Inside the hint's text (a press moved it there).
    Content,
    #[default]
    Elsewhere,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Timer {
    Show(f64),
    Hide(f64),
}

/// One hint.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InfoHintState {
    open: bool,
    pinned: bool,
    covered: bool,
    timer: Option<Timer>,
    focus: HintFocus,
}

impl InfoHintState {
    /// Closed.
    pub fn new() -> Self {
        Self::default()
    }

    /// `aria-expanded`; the hint shows only while open and uncovered.
    pub fn is_open(&self) -> bool {
        self.open && !self.covered
    }

    /// Whether a higher overlay currently covers this hint's surface (`useSurfaceCovered`).
    pub fn is_covered(&self) -> bool {
        self.covered
    }

    /// Update overlay coverage (`#1133`): being covered immediately hides and clears timers.
    pub fn set_covered(&mut self, covered: bool) {
        self.covered = covered;
        if covered {
            self.hide();
        }
    }

    /// Opened by click, Enter or Space: ignores pointer leave.
    pub fn is_pinned(&self) -> bool {
        self.pinned
    }

    /// Where focus is.
    pub fn focus(&self) -> HintFocus {
        self.focus
    }

    fn show(&mut self, pinned: bool) {
        if self.covered {
            return;
        }
        self.timer = None;
        if pinned {
            self.pinned = true;
        }
        self.open = true;
    }

    fn hide(&mut self) {
        self.timer = None;
        self.pinned = false;
        if self.focus == HintFocus::Content {
            self.focus = HintFocus::Trigger;
        }
        self.open = false;
    }

    fn toggle(&mut self) {
        if self.is_open() && self.pinned { self.hide() } else { self.show(true) }
    }

    /// The pointer entered the button (`touch` pointers and covered surfaces are ignored).
    pub fn pointer_enter(&mut self, touch: bool, now_ms: f64) {
        if touch || self.covered {
            return;
        }
        self.timer = None;
        if !self.is_open() {
            self.timer = Some(Timer::Show(now_ms + OPEN_DELAY_MS));
        }
    }

    /// The pointer left the button or the hint.
    pub fn pointer_leave(&mut self, now_ms: f64) {
        self.timer = None;
        if self.is_open() && !self.pinned && self.focus != HintFocus::Trigger {
            self.timer = Some(Timer::Hide(now_ms + CLOSE_DELAY_MS));
        }
    }

    /// The pointer entered the hint: it stays.
    pub fn content_pointer_enter(&mut self) {
        self.timer = None;
    }

    /// The button took keyboard focus.
    pub fn focus_trigger(&mut self) {
        self.focus_trigger_with_restoring(false);
    }

    /// The button took focus; programmatic focus restoration (`restoring = true`) never opens the hint.
    pub fn focus_trigger_with_restoring(&mut self, restoring: bool) {
        self.focus = HintFocus::Trigger;
        if !restoring && !self.covered && !self.is_open() {
            self.show(false);
        }
    }

    /// A press inside the hint moved focus into it; that isn't leaving.
    pub fn focus_content(&mut self) {
        self.focus = HintFocus::Content;
    }

    /// Focus moved to something else.
    pub fn focus_elsewhere(&mut self) {
        let was = self.focus;
        self.focus = HintFocus::Elsewhere;
        if was != HintFocus::Elsewhere {
            self.hide();
        }
    }

    /// A click on the button.
    pub fn click(&mut self) {
        self.toggle();
    }

    /// An outside click dismisses the hint (returning focus to the trigger if content held it).
    pub fn outside_press(&mut self) {
        if self.open {
            self.hide();
        }
    }

    /// A key on the focused button or hint; returns whether it was consumed.
    pub fn key(&mut self, key: &rune::Key) -> bool {
        self.key_with_composing(key, false)
    }

    /// Like [`Self::key`], keeping Escape open while an IME composition is active (`#1133`).
    pub fn key_with_composing(&mut self, key: &rune::Key, composing: bool) -> bool {
        match key {
            rune::Key::Enter if self.focus == HintFocus::Trigger => {
                self.toggle();
                true
            }
            rune::Key::Text(t) if t == " " && self.focus == HintFocus::Trigger => {
                self.toggle();
                true
            }
            rune::Key::Escape if self.is_open() => {
                if composing {
                    return false;
                }
                self.hide();
                true
            }
            // The text holds nothing to tab to, so Tab carries on from the button.
            rune::Key::Tab if self.focus == HintFocus::Content => {
                self.hide();
                false
            }
            _ => false,
        }
    }

    /// The clock reached `now_ms`.
    pub fn tick(&mut self, now_ms: f64) {
        match self.timer {
            Some(Timer::Show(t)) if now_ms >= t => self.show(false),
            Some(Timer::Hide(t)) if now_ms >= t => self.hide(),
            _ => {}
        }
    }
}
