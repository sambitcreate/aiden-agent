//! `renderer/lib/composer-type-focus.ts`: ordinary typing outside a text field goes to the composer.
//!
//! The DOM probes (`isEditableTypingTarget`, `isReservedTypingSurface`, overlay detection) are the
//! host's job; it answers them through [`TypeFocusContext`], which is only consulted for a key
//! the event itself has not already settled.

/// `ComposerTypeFocusEvent`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TypeFocusEvent {
    /// `KeyboardEvent.key`.
    pub key: String,
    /// ⌘ / Windows key.
    pub meta_key: bool,
    /// Control.
    pub ctrl_key: bool,
    /// Option / Alt.
    pub alt_key: bool,
    /// A real AltGraph modifier.
    pub alt_graph: bool,
    /// Another handler took the event.
    pub default_prevented: bool,
    /// IME composition is running.
    pub is_composing: bool,
    /// Auto-repeat.
    pub repeat: bool,
    /// Legacy key code (229 while composing).
    pub key_code: Option<u32>,
}

/// `ComposerTypeFocusContext`: page facts, asked lazily.
pub trait TypeFocusContext {
    /// The composer already has focus.
    fn composer_focused(&self) -> bool;
    /// The composer is on screen and not inert.
    fn composer_available(&self) -> bool;
    /// It accepts text.
    fn composer_writable(&self) -> bool;
    /// Focus is in another editable field.
    fn editable(&self) -> bool;
    /// A dialog, menu, or popover layer is open (D21: injected).
    fn overlay_open(&self) -> bool;
    /// Focus is on a terminal, editor, shortcut recorder, device, or canvas.
    fn reserved_surface(&self) -> bool;
    /// IME composition is running.
    fn composing(&self) -> bool;
    /// Focus is on a button-like control.
    fn activation_control(&self) -> bool;
    /// macOS: Control+Option chords belong to commands.
    fn mac_os(&self) -> bool;
}

/// A plain-value [`TypeFocusContext`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TypeFocusFacts {
    /// See [`TypeFocusContext::composer_focused`].
    pub composer_focused: bool,
    /// See [`TypeFocusContext::composer_available`].
    pub composer_available: bool,
    /// See [`TypeFocusContext::composer_writable`].
    pub composer_writable: bool,
    /// See [`TypeFocusContext::editable`].
    pub editable: bool,
    /// See [`TypeFocusContext::overlay_open`].
    pub overlay_open: bool,
    /// See [`TypeFocusContext::reserved_surface`].
    pub reserved_surface: bool,
    /// See [`TypeFocusContext::composing`].
    pub composing: bool,
    /// See [`TypeFocusContext::activation_control`].
    pub activation_control: bool,
    /// See [`TypeFocusContext::mac_os`].
    pub mac_os: bool,
}

impl TypeFocusContext for TypeFocusFacts {
    fn composer_focused(&self) -> bool {
        self.composer_focused
    }
    fn composer_available(&self) -> bool {
        self.composer_available
    }
    fn composer_writable(&self) -> bool {
        self.composer_writable
    }
    fn editable(&self) -> bool {
        self.editable
    }
    fn overlay_open(&self) -> bool {
        self.overlay_open
    }
    fn reserved_surface(&self) -> bool {
        self.reserved_surface
    }
    fn composing(&self) -> bool {
        self.composing
    }
    fn activation_control(&self) -> bool {
        self.activation_control
    }
    fn mac_os(&self) -> bool {
        self.mac_os
    }
}

/// `ComposerTypeFocusDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeFocusDecision {
    /// Leave the key alone.
    Ignore,
    /// Focus the composer only.
    Focus,
    /// Focus the composer and insert the text.
    FocusAndInsert(String),
}

const NON_TEXT_KEYS: [&str; 37] = [
    "Alt",
    "AltGraph",
    "CapsLock",
    "Compose",
    "Control",
    "Dead",
    "Delete",
    "End",
    "Enter",
    "Escape",
    "Fn",
    "FnLock",
    "Help",
    "Home",
    "Hyper",
    "Insert",
    "Meta",
    "NumLock",
    "OS",
    "PageDown",
    "PageUp",
    "Pause",
    "PrintScreen",
    "Process",
    "ScrollLock",
    "Shift",
    "Super",
    "Symbol",
    "SymbolLock",
    "Tab",
    "Unidentified",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "ArrowUp",
    "Backspace",
    "ContextMenu",
];

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('F').is_some_and(|rest| (1..=2).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// `composerInsertTextFromKey`: the text a key types, if it types one UTF-16 unit.
pub fn composer_insert_text_from_key(key: &str) -> Option<String> {
    if NON_TEXT_KEYS.contains(&key) || is_function_key(key) {
        return None;
    }
    let mut units = key.encode_utf16();
    let first = units.next()?;
    if units.next().is_some() {
        return None;
    }
    (first >= 32).then(|| key.to_owned())
}

/// `decideComposerTypeFocus`.
pub fn decide_composer_type_focus(event: &TypeFocusEvent, context: &dyn TypeFocusContext) -> TypeFocusDecision {
    // The event's own facts first: the context may query the page.
    let alt_gr = event.alt_graph || (event.ctrl_key && event.alt_key && !context_mac_os_if_needed(event, context));
    if event.default_prevented
        || event.is_composing
        || event.key_code == Some(229)
        || event.meta_key
        || (event.ctrl_key && !alt_gr)
        || (event.alt_key && !alt_gr)
    {
        return TypeFocusDecision::Ignore;
    }
    let Some(text) = composer_insert_text_from_key(&event.key) else { return TypeFocusDecision::Ignore };
    if context.composing()
        || context.composer_focused()
        || context.editable()
        || context.reserved_surface()
        || !context.composer_available()
        || context.overlay_open()
    {
        return TypeFocusDecision::Ignore;
    }
    if text == " " && context.activation_control() {
        return TypeFocusDecision::Ignore;
    }
    if !context.composer_writable() {
        return TypeFocusDecision::Focus;
    }
    TypeFocusDecision::FocusAndInsert(text)
}

/// `macOS` is only read for a Control+Option chord without AltGraph.
fn context_mac_os_if_needed(event: &TypeFocusEvent, context: &dyn TypeFocusContext) -> bool {
    !event.alt_graph && event.ctrl_key && event.alt_key && context.mac_os()
}

/// `ApprovalFocusContext`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ApprovalFocusContext {
    /// Focus is in a typing surface.
    pub typing: bool,
    /// An overlay owns the keyboard.
    pub overlay_open: bool,
}

/// `approvalShouldTakeFocus`: a new approval card takes focus only from an idle position.
pub fn approval_should_take_focus(context: ApprovalFocusContext) -> bool {
    !context.typing && !context.overlay_open
}

/// `EscapeStopContext`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EscapeStopContext {
    /// The key.
    pub key: String,
    /// Another handler took the event.
    pub default_prevented: bool,
    /// IME composition is running.
    pub is_composing: bool,
    /// Auto-repeat.
    pub repeat: bool,
    /// A response runs and Stop is enabled.
    pub can_stop: bool,
    /// The composer is empty.
    pub draft_empty: bool,
}

/// `escapeStopsGeneration`: Escape in an empty composer stops the response.
pub fn escape_stops_generation(context: &EscapeStopContext) -> bool {
    context.key == "Escape"
        && !context.default_prevented
        && !context.is_composing
        && !context.repeat
        && context.can_stop
        && context.draft_empty
}

/// `insertTextIntoTextarea`: replace the selection with `text`; returns the new value and caret.
pub fn insert_text_at_selection(value: &str, selection: std::ops::Range<usize>, text: &str) -> (String, usize) {
    let start = selection.start.min(value.len());
    let end = selection.end.clamp(start, value.len());
    let next = format!("{}{text}{}", &value[..start], &value[end..]);
    (next, start + text.len())
}
