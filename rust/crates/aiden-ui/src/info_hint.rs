//! Ports renderer/components/ui-info-hint.tsx (`InfoHint`'s open, pin, timer and focus rules)
//!
//! A small ⓘ button that explains one thing. It opens on hover after 250 ms and on keyboard
//! focus without taking focus; click, Enter or Space pins it until the next press, Escape, blur
//! or an outside press. Hiding while focus is inside the text hands focus back to the button.

/// Pointer rest before a hovered hint opens.
pub const OPEN_DELAY_MS: f64 = 250.0;
/// Grace before a left, unpinned hint closes.
pub const CLOSE_DELAY_MS: f64 = 120.0;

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
    timer: Option<Timer>,
    focus: HintFocus,
}

impl InfoHintState {
    /// Closed.
    pub fn new() -> Self {
        Self::default()
    }

    /// `aria-expanded`; the hint shows.
    pub fn is_open(&self) -> bool {
        self.open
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
        if self.open && self.pinned { self.hide() } else { self.show(true) }
    }

    /// The pointer entered the button (`touch` pointers are ignored).
    pub fn pointer_enter(&mut self, touch: bool, now_ms: f64) {
        if touch {
            return;
        }
        self.timer = None;
        if !self.open {
            self.timer = Some(Timer::Show(now_ms + OPEN_DELAY_MS));
        }
    }

    /// The pointer left the button or the hint.
    pub fn pointer_leave(&mut self, now_ms: f64) {
        self.timer = None;
        if self.open && !self.pinned && self.focus != HintFocus::Trigger {
            self.timer = Some(Timer::Hide(now_ms + CLOSE_DELAY_MS));
        }
    }

    /// The pointer entered the hint: it stays.
    pub fn content_pointer_enter(&mut self) {
        self.timer = None;
    }

    /// The button took keyboard focus.
    pub fn focus_trigger(&mut self) {
        self.focus = HintFocus::Trigger;
        if !self.open {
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

    /// A key on the focused button or hint; returns whether it was consumed.
    pub fn key(&mut self, key: &rune::Key) -> bool {
        match key {
            rune::Key::Enter if self.focus == HintFocus::Trigger => {
                self.toggle();
                true
            }
            rune::Key::Text(t) if t == " " && self.focus == HintFocus::Trigger => {
                self.toggle();
                true
            }
            rune::Key::Escape if self.open => {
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
