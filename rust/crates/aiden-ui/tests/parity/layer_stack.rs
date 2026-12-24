//! port-of: renderer/lib/layer-stack.test.tsx

use aiden_ui::components::overlay::{DialogState, EscapeOutcome, MenuState, PopoverState, route_escape};
use aiden_ui::components::shell::{SidebarLimits, SplitView};
use aiden_ui::layers::{EscapeKey, LayerKind, LayerSlot, LayerStack};
use rune::Key;

/// ts: the newest layer is on top until it closes
#[test]
fn the_newest_layer_is_on_top_until_it_closes() {
    let mut l = LayerStack::new();
    let menu = l.open(LayerKind::Menu, None, false);
    let popover = l.open(LayerKind::Popover, None, false);
    assert!(l.is_top(popover));
    assert!(!l.is_top(menu));
    l.close(popover);
    assert!(!l.is_top(popover));
    assert!(l.is_top(menu));
    l.close(popover);
    assert!(l.is_top(menu), "closing twice leaves the other layers alone");
    l.close(menu);
    assert!(!l.has_open());
}

/// ts: anything but a panel covers a panel, whenever it opened, and panels never cover each other
#[test]
fn anything_but_a_panel_covers_a_panel_whenever_it_opened_and_panels_never_cover_each_other() {
    let mut l = LayerStack::new();
    let sheet = l.open(LayerKind::Sheet, None, false);
    let tools = l.open(LayerKind::Panel, None, false);
    let bot = l.open(LayerKind::Panel, None, false);
    assert!(!l.is_top(tools), "the sheet opened first and still covers the panel");
    assert!(l.is_top(sheet), "a panel never covers a sheet");
    l.close(sheet);
    assert!(l.is_top(tools));
    assert!(l.is_top(bot));
    let dialog = l.open(LayerKind::Modal, Some("dialog"), false);
    assert!(!l.is_top(tools));
    assert!(l.has_open_matching(|layer| layer.name.as_deref() == Some("dialog")));
    l.close(dialog);
    l.close(tools);
    l.close(bot);
}

/// ts: Escape goes to the uncovered layers, newest first, until one handles it
#[test]
fn escape_goes_to_the_uncovered_layers_newest_first_until_one_handles_it() {
    let mut l = LayerStack::new();
    let lower = l.open(LayerKind::Sheet, None, true);
    let upper = l.open(LayerKind::Sheet, None, true);
    let mut heard: Vec<&str> = Vec::new();
    let handle = |heard: &mut Vec<&str>, id| {
        if id == upper {
            heard.push("upper");
            true
        } else {
            heard.push("lower");
            false
        }
    };
    l.dispatch_escape(EscapeKey::ESCAPE, |id| handle(&mut heard, id));
    assert_eq!(heard, ["upper"]);
    l.close(upper);
    l.dispatch_escape(EscapeKey::ESCAPE, |id| handle(&mut heard, id));
    assert_eq!(heard, ["upper", "lower"]);

    heard.clear();
    l.dispatch_escape(EscapeKey { composing: true, ..EscapeKey::ESCAPE }, |id| handle(&mut heard, id));
    l.dispatch_escape(EscapeKey { default_prevented: true, ..EscapeKey::ESCAPE }, |id| handle(&mut heard, id));
    assert!(heard.is_empty(), "composing and already handled Escapes reach no layer");

    l.close(lower);
    l.dispatch_escape(EscapeKey::ESCAPE, |id| handle(&mut heard, id));
    assert!(heard.is_empty(), "a closed layer stops listening");
}

/// ts: useLayer joins while open and leaves when closed or unmounted, once even under StrictMode
#[test]
fn use_layer_joins_while_open_and_leaves_when_closed_or_unmounted_once_even_under_strict_mode() {
    let mut l = LayerStack::new();
    let mut slot = LayerSlot::default();
    let mut heard = 0;
    // A double render (StrictMode) syncs twice: one registration.
    slot.sync(&mut l, true, LayerKind::Panel, None, true);
    slot.sync(&mut l, true, LayerKind::Panel, None, true);
    l.dispatch_escape(EscapeKey::ESCAPE, |_| {
        heard += 1;
        false
    });
    assert_eq!(heard, 1);
    slot.sync(&mut l, false, LayerKind::Panel, None, true);
    assert!(!l.has_open());
    slot.sync(&mut l, true, LayerKind::Panel, None, true);
    let current = slot.id();
    l.dispatch_escape(EscapeKey::ESCAPE, |id| {
        heard += if Some(id) == current { 10 } else { 1 };
        false
    });
    assert_eq!(heard, 11, "the newest onEscape runs");
    slot.sync(&mut l, false, LayerKind::Panel, None, true);
    assert!(!l.has_open());
}

/// A custom sheet under a dialog, both open.
struct Harness {
    layers: LayerStack,
    dialog: DialogState,
    sheet: LayerSlot,
    sheet_open: bool,
}

impl Harness {
    fn new(dismiss_disabled: bool) -> Self {
        let mut layers = LayerStack::new();
        let mut sheet = LayerSlot::default();
        sheet.sync(&mut layers, true, LayerKind::Sheet, None, true);
        let mut dialog = DialogState::new();
        dialog.dismiss_disabled = dismiss_disabled;
        dialog.open(&mut layers, None);
        Self { layers, dialog, sheet, sheet_open: true }
    }

    fn escape(&mut self, key: EscapeKey) {
        let outcome = self.dialog.escape(&mut self.layers, key);
        let sheet_id = self.sheet.id();
        let mut close_sheet = false;
        route_escape(
            &self.layers,
            key,
            |_| outcome != EscapeOutcome::Ignored,
            |id| {
                if Some(id) == sheet_id {
                    close_sheet = true;
                    return true;
                }
                false
            },
        );
        if close_sheet {
            self.sheet_open = false;
            self.sheet.sync(&mut self.layers, false, LayerKind::Sheet, None, true);
        }
    }
}

/// ts: a custom layer ignores Escape while a dialog is open and takes it once the dialog closes
#[test]
fn a_custom_layer_ignores_escape_while_a_dialog_is_open_and_takes_it_once_the_dialog_closes() {
    let mut h = Harness::new(false);
    h.escape(EscapeKey::ESCAPE);
    assert!(!h.dialog.open);
    assert!(h.sheet_open, "Sheet open");
    h.escape(EscapeKey::ESCAPE);
    assert!(!h.sheet_open, "Sheet closed");
}

/// ts: a dialog that refuses to close still keeps Escape from the layer under it
#[test]
fn a_dialog_that_refuses_to_close_still_keeps_escape_from_the_layer_under_it() {
    let mut h = Harness::new(true);
    h.escape(EscapeKey::ESCAPE);
    assert!(h.dialog.open);
    assert!(h.sheet_open);
}

/// ts: Escape that ends an input method's composition leaves a dialog open
#[test]
fn escape_that_ends_an_input_methods_composition_leaves_a_dialog_open() {
    let mut h = Harness::new(false);
    h.escape(EscapeKey { composing: true, ..EscapeKey::ESCAPE });
    assert!(h.dialog.open);
    h.escape(EscapeKey::ESCAPE);
    assert!(!h.dialog.open);
}

/// ts: an uncontrolled menu is on the stack only while open
#[test]
fn an_uncontrolled_menu_is_on_the_stack_only_while_open() {
    let mut l = LayerStack::new();
    let mut menu = MenuState::new();
    assert!(!l.has_open());
    menu.set_open(&mut l, true, true);
    assert!(l.has_open_kind(LayerKind::Menu));
    let _ = menu.key(&mut l, &Key::Escape, &[aiden_ui::components::overlay::MenuNav::new("", false)], 0.0);
    assert!(!menu.open);
    assert!(!l.has_open());
}

/// ts: a dialog covers a sheet whichever opened first, and a sheet still covers a panel
#[test]
fn a_dialog_covers_a_sheet_whichever_opened_first_and_a_sheet_still_covers_a_panel() {
    let mut l = LayerStack::new();
    let panel = l.open(LayerKind::Panel, None, false);
    let dialog = l.open(LayerKind::Modal, None, false);
    let sheet = l.open(LayerKind::Sheet, None, false);
    assert!(!l.is_top(sheet), "the sheet opened later but sits under the dialog");
    assert!(l.is_top(dialog));
    assert!(!l.is_top(panel));
    l.close(dialog);
    assert!(l.is_top(sheet));
    assert!(!l.is_top(panel));
    l.close(sheet);
    l.close(panel);
}

/// ts: the compact sidebar leaves Tab to a dialog that opened before it
#[test]
fn the_compact_sidebar_leaves_tab_to_a_dialog_that_opened_before_it() {
    let mut l = LayerStack::new();
    let mut dialog = DialogState::new();
    dialog.open(&mut l, None);
    let mut split = SplitView::with_limits(SidebarLimits::COMPONENT_DEFAULT, true, f32::NAN, 600.0);
    assert!(SplitView::is_compact(600.0));
    split.set_compact_open(&mut l, true);
    assert!(split.compact_open());
    assert!(!split.traps_tab(&l), "the sidebar left Tab to the dialog");
    dialog.close(&mut l);
    assert!(split.traps_tab(&l), "with the dialog gone the compact sidebar traps Tab");
}

/// ts: a controlled menu hears each open change once and joins the stack while open
#[test]
fn a_controlled_menu_hears_each_open_change_once_and_joins_the_stack_while_open() {
    let mut l = LayerStack::new();
    let mut menu = MenuState::new();
    menu.set_open(&mut l, true, true);
    menu.set_open(&mut l, true, true);
    assert!(l.has_open_kind(LayerKind::Menu));
    let _ = menu.key(&mut l, &Key::Escape, &[aiden_ui::components::overlay::MenuNav::new("", false)], 0.0);
    assert_eq!(menu.changes, [true, false]);
    assert!(!l.has_open());
}

/// ts: a Popover open by default joins the stack and leaves it when it closes
#[test]
fn a_popover_open_by_default_joins_the_stack_and_leaves_it_when_it_closes() {
    let mut l = LayerStack::new();
    let mut popover = PopoverState::new(&mut l, true);
    assert!(l.has_open_kind(LayerKind::Popover));
    assert_eq!(popover.escape(&mut l, EscapeKey::ESCAPE), EscapeOutcome::Closed);
    assert!(!l.has_open());
}

/// ts: a menu unmounted while open leaves the stack
#[test]
fn a_menu_unmounted_while_open_leaves_the_stack() {
    let mut l = LayerStack::new();
    let mut menu = MenuState::new();
    menu.set_open(&mut l, true, false);
    assert!(l.has_open_kind(LayerKind::Menu));
    menu.unmount(&mut l);
    assert!(!l.has_open());
}

/// ts: a context menu joins the stack while open
#[test]
fn a_context_menu_joins_the_stack_while_open() {
    let mut l = LayerStack::new();
    let mut menu = MenuState::new();
    assert!(!l.has_open());
    // A secondary click opens it at the pointer.
    menu.set_open(&mut l, true, false);
    assert!(l.has_open_kind(LayerKind::Menu));
    let _ = menu.key(&mut l, &Key::Escape, &[aiden_ui::components::overlay::MenuNav::new("", false)], 0.0);
    assert!(!l.has_open());
}
