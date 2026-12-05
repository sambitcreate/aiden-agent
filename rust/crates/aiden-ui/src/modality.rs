//! Ports renderer/lib/input-modality.ts
//!
//! Whether the person last used the keyboard or a pointer, so focus rings draw only for keyboard
//! navigation (design.md 2.11). Rune already draws rings for keyboard focus only; this tracker is
//! the plain value the shell and tests read (D21), fed from the same events.

/// `InputModality`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputModality {
    Keyboard,
    Pointer,
}

impl InputModality {
    /// `data-input-modality`.
    pub const fn as_str(self) -> &'static str {
        match self {
            InputModality::Keyboard => "keyboard",
            InputModality::Pointer => "pointer",
        }
    }
}

/// A keydown as `modalityFromKeydown` reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModalityKey<'a> {
    pub key: &'a str,
    pub meta: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// `modalityFromKeydown`: bare modifiers and ⌘/Ctrl/Alt chords keep whatever was in use.
pub fn modality_from_keydown(event: ModalityKey<'_>) -> Option<InputModality> {
    if matches!(event.key, "Meta" | "Control" | "Alt" | "Shift") {
        return None;
    }
    if event.meta || event.ctrl || event.alt {
        return None;
    }
    Some(InputModality::Keyboard)
}

/// The modality a Rune key implies (modifier-only presses never reach `on_key` as keys).
pub fn modality_from_rune_key(event: &rune::KeyEvent) -> Option<InputModality> {
    let m = event.mods;
    if matches!(event.key, rune::Key::Command(_)) || m.cmd || m.ctrl || m.alt || m.logo {
        return None;
    }
    Some(InputModality::Keyboard)
}

/// `pointerMoveSteersFocus`: a moving pointer inside a menu, menubar or listbox steers hover
/// focus; a still pointer (content shifted under it) or one elsewhere does not.
pub fn pointer_move_steers_focus(dx: f32, dy: f32, in_hover_focus_container: bool) -> bool {
    if dx == 0.0 && dy == 0.0 {
        return false;
    }
    in_hover_focus_container
}

/// `installInputModality`: the window-lifetime tracker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModalityTracker {
    modality: Option<InputModality>,
    installed: bool,
}

impl Default for ModalityTracker {
    fn default() -> Self {
        Self::install()
    }
}

impl ModalityTracker {
    /// Starts tracking; nothing is recorded until the first input, so rings stay on.
    pub fn install() -> Self {
        Self { modality: None, installed: true }
    }

    /// The uninstall function: stops tracking and keeps the last value.
    pub fn uninstall(&mut self) {
        self.installed = false;
    }

    /// `data-input-modality`, or `None` before any input.
    pub fn current(&self) -> Option<InputModality> {
        self.modality
    }

    /// Whether keyboard focus rings may draw.
    pub fn rings_visible(&self) -> bool {
        self.modality != Some(InputModality::Pointer)
    }

    fn set(&mut self, modality: InputModality) {
        if self.installed {
            self.modality = Some(modality);
        }
    }

    /// A keydown (capture phase).
    pub fn key(&mut self, event: ModalityKey<'_>) {
        if let Some(m) = modality_from_keydown(event) {
            self.set(m);
        }
    }

    /// A pointer press.
    pub fn pointer_down(&mut self) {
        self.set(InputModality::Pointer);
    }

    /// A pointer move by `(dx, dy)` over a hover-focus container or not.
    pub fn pointer_move(&mut self, dx: f32, dy: f32, in_hover_focus_container: bool) {
        if pointer_move_steers_focus(dx, dy, in_hover_focus_container) {
            self.set(InputModality::Pointer);
        }
    }
}
