//! AT-safe last-chance Type-to-Compose router (`W3-5`, Owner Decision Q5).
//!
//! On active chat routes (`Route::Home | Route::Chat { .. }`), unhandled printable non-`Space`
//! keys — and plain `⌘V` / `Ctrl+V` / `Shift+Insert` paste chords when no input is focused —
//! focus `COMPOSER_INPUT_KEY` and insert or paste into the composer.
//!
//! Strictly disabled when any guard fires:
//! - `Space` (preserved for transcript scrolling and control activation)
//! - `F6` / function / non-printable navigation keys (unaffected)
//! - Any modal, popover, menu, or drawer is open
//! - Text is selected in the transcript (`tx.text_selection().is_some()`)
//! - A modifier chord is held (other than plain paste or non-macOS AltGraph)
//! - IME composition is active
//! - AccessKit / screen-reader reading mode (`s.shell.a11y_active` or a focused document landmark)
//! - Focus is in an editable input or reserved surface (terminal, design canvas, browser, etc.)

use aiden_composer_core::type_focus::{
    TypeFocusDecision, TypeFocusEvent, TypeFocusFacts, decide_composer_type_focus, insert_text_at_selection,
};
use aiden_core::Platform;
use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_shell_core::route::Route;
use rune::{Key, KeyEvent, Tx};

use crate::app::App;

/// Explicit reason why [`handle_key`] declined to route a key to the composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeToComposeBlock {
    NotChatRoute,
    ComposerAlreadyFocused,
    SpaceKey,
    ImeComposing,
    AssistiveReadingMode,
    TextSelectionActive,
    OverlayOrDrawerOpen,
    EditableOrReservedSurface,
    NotPrintableOrPaste,
}

/// Action decided by [`decide`] for a last-chance key press.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeToComposeAction {
    /// Leave the key alone (with the first blocking guard for diagnostics/tests).
    Ignore(TypeToComposeBlock),
    /// Focus the composer without inserting (read-only composer).
    FocusOnly,
    /// Focus the composer and insert `String`.
    FocusAndInsert(String),
    /// Focus the composer and read/paste from the clipboard.
    FocusAndPaste,
}

/// Returns `true` when `focused` sits on a document or transcript reading landmark where a screen
/// reader or caret-browsing user expects single-key reading commands instead of composer stealing.
#[must_use]
pub fn is_document_reading_landmark(focused: Option<&str>) -> bool {
    let Some(focused) = focused else { return false };
    let leaf = focused.rsplit('/').next().unwrap_or(focused);
    leaf.starts_with("msg-")
        || leaf.starts_with("aiden-ui-")
        || leaf.starts_with("html-guest-")
        || leaf.starts_with("html-artifact-")
        || leaf.ends_with("-document")
        || leaf.ends_with("-article")
        || leaf == "conversation"
        || leaf == aiden_feature_transcript::list::SCROLL_KEY
        || focused.contains("/html-guest-")
}

/// Returns `true` when any modal, popover, menu, or drawer is open over the chat surface.
#[must_use]
pub fn overlay_or_drawer_open(s: &App) -> bool {
    s.modal_open()
        || aiden_feature_composer::ComposerHost::overlay_open(s)
        || s.shell.overlay_open()
        || s.shell.split.compact_open()
        || s.kernel.overlays.any_open()
        || s.editor_menu.is_some()
        || s.attach_workspace.chat_id.is_some()
        || s.worktree_delete.target.is_some()
        || s.design_pane.logs_drawer.open
        || s.transcript_ui.visual_menu_open.is_some()
        || s.transcript_ui.file_menu.open.is_some()
        || s.subagents_ui.helper_ui.iter().any(|ui| ui.file_menu.open.is_some())
        || s.transcript_ui.visual_expanded_html.is_some()
        || s.transcript_ui.mermaid_lightbox.is_some()
        || s.transcript_ui.image_context_menu.is_some()
        || s.transcript_ui.fork_context_menu.is_some()
        || s.transcript_ui.link_menu_at.is_some()
        || s.transcript_ui.open_quote.is_some()
}

/// Returns `true` when focus sits on `COMPOSER_INPUT_KEY` (exact or path-qualified).
fn is_composer_key(focused: Option<&str>) -> bool {
    focused.is_some_and(|f| f.rsplit('/').next().unwrap_or(f) == COMPOSER_INPUT_KEY)
}

/// Returns `true` when any shell or chat text field has an active IME composition.
fn is_ime_composing(s: &App) -> bool {
    s.composer.edit.is_composing() || s.shell.search.is_composing() || s.transcript_ui.find.query.is_composing()
}

/// Returns `true` when AccessKit / screen-reader reading mode is active or focus sits on a
/// document/transcript reading landmark.
fn is_assistive_reading_mode(s: &App, tx: &Tx) -> bool {
    tx.assistive_technology() || s.shell.a11y_active || is_document_reading_landmark(tx.focused())
}

/// Returns `true` when focus sits in a reserved non-composer typing or interactive surface.
#[must_use]
pub fn is_reserved_surface(s: &App, tx: &Tx) -> bool {
    if crate::commands::is_typing(s, tx) {
        return true;
    }
    if tx.focus_within(crate::terminal::TERMINAL_DRAWER_KEY)
        || tx.focus_within("environment-workbench")
        || tx.focus_within("browser-floating")
        || tx.focus_within("design-canvas")
    {
        return true;
    }
    false
}

/// Same as [`is_reserved_surface`], except focus inside `COMPOSER_INPUT_KEY` itself is allowed
/// (used when an async clipboard paste lands after focusing the composer).
fn is_non_composer_reserved_surface(s: &App, tx: &Tx) -> bool {
    if !is_composer_key(tx.focused()) && crate::commands::is_typing(s, tx) {
        return true;
    }
    tx.focus_within(crate::terminal::TERMINAL_DRAWER_KEY)
        || tx.focus_within("environment-workbench")
        || tx.focus_within("browser-floating")
        || tx.focus_within("design-canvas")
}

/// Returns `true` when `ev` is a plain paste shortcut (`⌘V` on macOS, `Ctrl+V` elsewhere, or `Shift+Insert`).
#[must_use]
pub fn is_paste_chord(ev: &KeyEvent, platform: Platform) -> bool {
    let shift_insert =
        ev.key == Key::Insert && ev.mods.shift && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.logo;
    if shift_insert {
        return true;
    }
    let is_v =
        matches!(ev.key, Key::Command('v' | 'V')) || matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("v"));
    if !is_v || ev.mods.alt || ev.mods.shift {
        return false;
    }
    if platform == Platform::MacOs {
        ev.mods.cmd && !ev.mods.ctrl
    } else {
        (ev.mods.ctrl || ev.mods.cmd) && !ev.mods.logo
    }
}

/// Returns `true` when `ev` is the Space bar (`Key::Text(" ")`).
#[must_use]
pub fn is_space_key(ev: &KeyEvent) -> bool {
    matches!(&ev.key, Key::Text(t) if t == " ")
}

/// Evaluates every Q5 guard and returns the routing action for `ev`.
#[must_use]
pub fn decide(s: &App, ev: &KeyEvent, tx: &Tx) -> TypeToComposeAction {
    if is_space_key(ev) {
        return TypeToComposeAction::Ignore(TypeToComposeBlock::SpaceKey);
    }
    let composer_available = matches!(s.route(), Route::Home | Route::Chat { .. }) && !s.chat_load_failed;
    if !composer_available {
        return TypeToComposeAction::Ignore(TypeToComposeBlock::NotChatRoute);
    }
    let composer_focused = s.composer.edit.focused || is_composer_key(tx.focused());
    if composer_focused {
        return TypeToComposeAction::Ignore(TypeToComposeBlock::ComposerAlreadyFocused);
    }
    if is_ime_composing(s) {
        return TypeToComposeAction::Ignore(TypeToComposeBlock::ImeComposing);
    }
    if is_assistive_reading_mode(s, tx) {
        return TypeToComposeAction::Ignore(TypeToComposeBlock::AssistiveReadingMode);
    }
    if tx.text_selection().is_some() {
        return TypeToComposeAction::Ignore(TypeToComposeBlock::TextSelectionActive);
    }
    if overlay_or_drawer_open(s) {
        return TypeToComposeAction::Ignore(TypeToComposeBlock::OverlayOrDrawerOpen);
    }
    if is_reserved_surface(s, tx) {
        return TypeToComposeAction::Ignore(TypeToComposeBlock::EditableOrReservedSurface);
    }
    if is_paste_chord(ev, s.env.platform) {
        return TypeToComposeAction::FocusAndPaste;
    }

    let dom = aiden_kernel::rune_input::from_tx(ev, tx, s.env.platform);
    let event = TypeFocusEvent {
        key: dom.event.key,
        meta_key: dom.event.meta_key,
        ctrl_key: dom.event.ctrl_key,
        alt_key: dom.event.alt_key,
        alt_graph: false,
        default_prevented: false,
        is_composing: false,
        repeat: dom.repeat,
        key_code: None,
    };
    let facts = TypeFocusFacts {
        composer_focused: false,
        composer_available: true,
        composer_writable: true,
        editable: false,
        overlay_open: false,
        reserved_surface: false,
        composing: false,
        activation_control: false,
        mac_os: s.env.platform == Platform::MacOs,
    };
    match decide_composer_type_focus(&event, &facts) {
        TypeFocusDecision::Ignore => TypeToComposeAction::Ignore(TypeToComposeBlock::NotPrintableOrPaste),
        TypeFocusDecision::Focus => TypeToComposeAction::FocusOnly,
        TypeFocusDecision::FocusAndInsert(text) => TypeToComposeAction::FocusAndInsert(text),
    }
}

fn insert_into_composer(s: &mut App, text: &str, tx: &mut Tx) {
    let start = s.composer.edit.anchor.min(s.composer.edit.focus);
    let end = s.composer.edit.anchor.max(s.composer.edit.focus);
    let (next, caret) = insert_text_at_selection(&s.composer.edit.text, start..end, text);
    s.composer.edit.text = next;
    s.composer.edit.set_caret(caret);
    s.composer.typed.changed(&s.composer.edit, Some(rune::InputCause::Typed), !s.composer.driven);
    s.composer.edit.focused = true;
    s.composer.send_error = None;
    tx.focus(COMPOSER_INPUT_KEY, false);
    s.sync();
}

/// Last-chance `on_key` router: focuses the composer and inserts/pastes when every guard permits.
pub fn handle_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match decide(s, ev, tx) {
        TypeToComposeAction::Ignore(_) => false,
        TypeToComposeAction::FocusOnly => {
            s.composer.edit.focused = true;
            tx.focus(COMPOSER_INPUT_KEY, false);
            true
        }
        TypeToComposeAction::FocusAndInsert(text) => {
            insert_into_composer(s, &text, tx);
            true
        }
        TypeToComposeAction::FocusAndPaste => {
            let expected_route = s.route().clone();
            s.composer.edit.focused = true;
            tx.focus(COMPOSER_INPUT_KEY, false);
            tx.read_clipboard(move |app: &mut App, content, tx| {
                // Re-verify route identity, AT/reading mode, IME, text selection, overlays, and
                // non-composer reserved surfaces before applying an async clipboard paste.
                if *app.route() != expected_route
                    || app.chat_load_failed
                    || overlay_or_drawer_open(app)
                    || is_assistive_reading_mode(app, tx)
                    || is_ime_composing(app)
                    || tx.text_selection().is_some()
                    || is_non_composer_reserved_surface(app, tx)
                {
                    return;
                }
                let text = content.text();
                if !text.is_empty() {
                    insert_into_composer(app, text, tx);
                }
            });
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    #[test]
    fn paste_chord_matches_platform_shortcuts_and_rejects_other_chords() {
        let cmd_v = KeyEvent { key: Key::Command('v'), mods: Mods { cmd: true, ..Mods::default() } };
        let ctrl_v = KeyEvent { key: Key::Command('v'), mods: Mods { ctrl: true, ..Mods::default() } };
        let shift_ins = KeyEvent { key: Key::Insert, mods: Mods { shift: true, ..Mods::default() } };
        let cmd_shift_v = KeyEvent { key: Key::Command('v'), mods: Mods { cmd: true, shift: true, ..Mods::default() } };
        let alt_v = KeyEvent { key: Key::Text("v".to_owned()), mods: Mods { alt: true, ..Mods::default() } };

        assert!(is_paste_chord(&cmd_v, Platform::MacOs));
        assert!(!is_paste_chord(&ctrl_v, Platform::MacOs));
        assert!(is_paste_chord(&ctrl_v, Platform::Linux));
        assert!(is_paste_chord(&shift_ins, Platform::MacOs));
        assert!(is_paste_chord(&shift_ins, Platform::Linux));
        assert!(!is_paste_chord(&cmd_shift_v, Platform::MacOs));
        assert!(!is_paste_chord(&alt_v, Platform::MacOs));
    }

    #[test]
    fn document_reading_landmarks_and_space_key_are_detected() {
        assert!(is_document_reading_landmark(Some("conversation")));
        assert!(is_document_reading_landmark(Some(aiden_feature_transcript::list::SCROLL_KEY)));
        assert!(is_document_reading_landmark(Some("chat-page/msg-42")));
        assert!(is_document_reading_landmark(Some("aiden-ui-vis1")));
        assert!(is_document_reading_landmark(Some("html-guest-doc1")));
        assert!(!is_document_reading_landmark(None));
        assert!(!is_document_reading_landmark(Some("app")));
        assert!(!is_document_reading_landmark(Some("sidebar-toggle")));

        assert!(is_space_key(&KeyEvent { key: Key::Text(" ".to_owned()), mods: Mods::default() }));
        assert!(!is_space_key(&KeyEvent { key: Key::Text("a".to_owned()), mods: Mods::default() }));
    }
}
