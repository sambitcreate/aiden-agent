//! port-of: renderer/lib/focus-return.test.tsx

use aiden_ui::components::overlay::{DialogState, MenuState};
use aiden_ui::focus_return::{FocusWorld, ReturnFocusOptions, menu_should_return, return_focus};
use aiden_ui::layers::{EscapeKey, LayerStack};
use aiden_ui::presence::{ExitAnimation, Presence};
use aiden_ui::tooltip::{TooltipGroup, TooltipState};

/// A fake document: elements by name, their parent, flags, and the focused one.
#[derive(Default)]
struct Doc {
    els: Vec<El>,
    active: Option<&'static str>,
}

#[derive(Clone, Default)]
struct El {
    id: &'static str,
    parent: Option<&'static str>,
    attached: bool,
    hidden: bool,
    inert: bool,
    aria_hidden: bool,
    disabled: bool,
    refuses: bool,
    region: Option<&'static str>,
    region_entry: bool,
    app_root: bool,
}

impl Doc {
    fn add(&mut self, id: &'static str, f: impl FnOnce(&mut El)) {
        let mut e = El { id, attached: true, ..El::default() };
        f(&mut e);
        self.els.push(e);
    }
    fn get(&self, id: &str) -> Option<&El> {
        self.els.iter().find(|e| e.id == id)
    }
    fn remove(&mut self, id: &str) {
        for e in &mut self.els {
            if e.id == id || e.parent == Some(id) {
                e.attached = false;
            }
        }
    }
    fn chain(&self, id: &str) -> Vec<&El> {
        let mut out = Vec::new();
        let mut cur = self.get(id);
        while let Some(e) = cur {
            out.push(e);
            cur = e.parent.and_then(|p| self.get(p));
        }
        out
    }
}

impl FocusWorld for Doc {
    type Id = &'static str;
    fn usable(&self, id: &&'static str) -> bool {
        let chain = self.chain(id);
        !chain.is_empty()
            && chain.iter().all(|e| e.attached && !e.hidden && !e.inert && !e.aria_hidden)
            && !chain[0].disabled
    }
    fn focus(&mut self, id: &&'static str, _restoring: bool) -> bool {
        if self.get(id).is_some_and(|e| e.refuses) {
            return false;
        }
        self.active = Some(id);
        true
    }
    fn active(&self) -> Option<&'static str> {
        self.active.filter(|a| self.get(a).is_some_and(|e| e.attached))
    }
    fn contains(&self, ancestor: &&'static str, id: &&'static str) -> bool {
        self.chain(id).iter().any(|e| e.id == *ancestor)
    }
    fn region_entry(&self, region: &str) -> Option<&'static str> {
        let container = self.els.iter().find(|e| e.attached && e.region == Some(region))?;
        self.els.iter().find(|e| e.attached && e.region_entry && e.parent == Some(container.id)).map(|e| e.id)
    }
    fn app_root(&self) -> Option<&'static str> {
        self.els.iter().find(|e| e.attached && e.app_root).map(|e| e.id)
    }
}

fn no_region() -> ReturnFocusOptions<&'static str> {
    ReturnFocusOptions { region: None, closing: None }
}

fn message_box(d: &mut Doc) {
    d.add("composer", |e| e.region = Some("composer"));
    d.add("draft", |e| {
        e.parent = Some("composer");
        e.region_entry = true;
    });
}

/// ts: returnFocus skips removed, hidden, inert, aria-hidden and disabled candidates and lands on the first usable one
#[test]
fn return_focus_skips_removed_hidden_inert_aria_hidden_and_disabled_candidates_and_lands_on_the_first_usable_one() {
    let mut d = Doc::default();
    d.add("removed", |e| e.attached = false);
    d.add("hidden", |e| e.hidden = true);
    d.add("undisplayed", |e| e.hidden = true);
    d.add("inside-undisplayed", |e| e.parent = Some("undisplayed"));
    d.add("inert", |e| e.inert = true);
    d.add("inside-inert", |e| e.parent = Some("inert"));
    d.add("aria-hidden", |e| e.aria_hidden = true);
    d.add("inside-aria-hidden", |e| e.parent = Some("aria-hidden"));
    d.add("disabled", |e| e.disabled = true);
    d.add("target", |_| {});
    d.add("later", |_| {});
    let candidates = [
        None,
        Some("removed"),
        Some("hidden"),
        Some("inside-undisplayed"),
        Some("inside-inert"),
        Some("inside-aria-hidden"),
        Some("disabled"),
        Some("target"),
        Some("later"),
    ];
    assert_eq!(return_focus(&mut d, &candidates, &no_region()), Some("target"));
    assert_eq!(d.active, Some("target"));
}

/// ts: a candidate that does not take focus gives the next one its turn
#[test]
fn a_candidate_that_does_not_take_focus_gives_the_next_one_its_turn() {
    let mut d = Doc::default();
    d.add("refuses", |e| e.refuses = true);
    d.add("next", |_| {});
    assert_eq!(return_focus(&mut d, &[Some("refuses"), Some("next")], &no_region()), Some("next"));
    assert_eq!(d.active, Some("next"));
}

/// ts: the fallbacks never take focus the app already moved somewhere on purpose
#[test]
fn the_fallbacks_never_take_focus_the_app_already_moved_somewhere_on_purpose() {
    let mut d = Doc::default();
    message_box(&mut d);
    d.add("gone", |e| e.attached = false);
    d.add("search", |_| {});
    d.active = Some("search");
    assert_eq!(return_focus(&mut d, &[Some("gone")], &ReturnFocusOptions::default()), None);
    assert_eq!(d.active, Some("search"), "focus stays on what the app chose");
    // Focus still inside the surface that is closing is lost, though.
    d.add("tray", |_| {});
    d.add("row", |e| e.parent = Some("tray"));
    d.active = Some("row");
    let opts = ReturnFocusOptions { closing: Some("tray"), ..ReturnFocusOptions::default() };
    assert_eq!(return_focus(&mut d, &[Some("gone")], &opts), Some("draft"));
}

/// ts: with every candidate gone, focus falls back to the message box, then the app root
#[test]
fn with_every_candidate_gone_focus_falls_back_to_the_message_box_then_the_app_root() {
    let mut d = Doc::default();
    message_box(&mut d);
    d.add("root", |e| e.app_root = true);
    d.add("gone", |e| e.attached = false);
    assert_eq!(return_focus(&mut d, &[Some("gone")], &ReturnFocusOptions::default()), Some("draft"));
    d.remove("composer");
    d.active = None;
    assert_eq!(return_focus(&mut d, &[Some("gone")], &ReturnFocusOptions::default()), Some("root"));
    d.remove("root");
    d.add("before", |_| {});
    d.active = Some("before");
    assert_eq!(return_focus(&mut d, &[Some("gone")], &ReturnFocusOptions::default()), None, "nothing would take focus");
    assert_eq!(d.active, Some("before"), "focus stays where it was");
}

/// ts: a tooltip opens when its trigger is focused, but not when focus is put back on it
#[test]
fn a_tooltip_opens_when_its_trigger_is_focused_but_not_when_focus_is_put_back_on_it() {
    let mut group = TooltipGroup::default();
    let mut tip = TooltipState::default();
    tip.focus(false);
    tip.tick(0.0);
    assert!(tip.is_open(), "keyboard focus shows the hint");
    tip.close(&mut group, 10.0);
    assert!(!tip.is_open());
    // returnFocus puts focus back on the trigger.
    tip.focus(true);
    tip.tick(30.0);
    assert!(!tip.is_open(), "restored focus leaves the hint closed");
}

/// ts: a Dialog whose opener was removed while open returns focus to the message box, not the page
#[test]
fn a_dialog_whose_opener_was_removed_while_open_returns_focus_to_the_message_box_not_the_page() {
    let mut d = Doc::default();
    message_box(&mut d);
    d.add("delete-chat", |_| {});
    d.add("dialog", |_| {});
    d.add("dialog-delete", |e| e.parent = Some("dialog"));
    let mut layers = LayerStack::new();
    let mut dialog = DialogState::new();
    d.active = Some("delete-chat");
    dialog.open(&mut layers, Some("delete-chat"));
    d.active = Some("dialog-delete");
    // Confirm removes the row that opened it.
    d.remove("delete-chat");
    dialog.escape(&mut layers, EscapeKey::ESCAPE);
    assert!(!dialog.open);
    let opener = dialog.opener.clone();
    let candidates: Vec<Option<&'static str>> = vec![opener.as_deref().and_then(|o| d.get(o).map(|e| e.id))];
    let opts = ReturnFocusOptions { closing: Some("dialog"), ..ReturnFocusOptions::default() };
    assert_eq!(return_focus(&mut d, &candidates, &opts), Some("draft"));
}

/// ts: a closing ${kind} stays on screen until its exit animation ends
#[test]
fn a_closing_kind_stays_on_screen_until_its_exit_animation_ends() {
    for _kind in ["Dialog", "AlertDialog"] {
        // Content and overlay each run an exit animation.
        let exits = [
            ExitAnimation { id: 1, end_ms: 120.0, local_ms: 0.0 },
            ExitAnimation { id: 2, end_ms: 120.0, local_ms: 0.0 },
        ];
        let mut content = Presence::new(true);
        content.set_present(false, &exits, false, 0.0);
        assert!(content.rendered(), "the dialog is still mounted while it animates out");
        assert!(content.exiting(), "data-state=closed");
        content.animation_finished(1);
        content.animation_finished(2);
        assert!(!content.rendered());
    }
}

fn menu_close(d: &mut Doc, menu: &mut MenuState, layers: &mut LayerStack, trigger: &'static str) {
    menu.set_open(layers, false, false);
    d.remove("menu");
    if menu_should_return(d, Some(&"menu")) {
        let _ = return_focus(d, &[Some(trigger)], &ReturnFocusOptions { region: None, closing: Some("menu") });
    }
}

fn menu_doc() -> Doc {
    let mut d = Doc::default();
    d.add("live-app", |_| {});
    d.add("menu", |_| {});
    d.add("item", |e| e.parent = Some("menu"));
    d
}

/// ts: a card that opens after its item is chosen, before the menu's return-focus, keeps focus once the menu has gone
#[test]
fn a_card_that_opens_after_its_item_is_chosen_before_the_menus_return_focus_keeps_focus_once_the_menu_has_gone() {
    let mut d = menu_doc();
    let mut layers = LayerStack::new();
    let mut menu = MenuState::new();
    menu.set_open(&mut layers, true, true);
    d.active = Some("item");
    // The chosen item raises a card that focuses itself as it mounts.
    d.add("not-now", |_| {});
    d.active = Some("not-now");
    menu_close(&mut d, &mut menu, &mut layers, "live-app");
    assert_eq!(d.active, Some("not-now"), "the card keeps focus");
}

/// ts: a plain item and Escape return focus to the menu's button
#[test]
fn a_plain_item_and_escape_return_focus_to_the_menus_button() {
    let mut d = menu_doc();
    let mut layers = LayerStack::new();
    let mut menu = MenuState::new();
    menu.set_open(&mut layers, true, true);
    d.active = Some("item");
    menu_close(&mut d, &mut menu, &mut layers, "live-app");
    assert_eq!(d.active, Some("live-app"));
    d.add("menu", |_| {});
    d.add("item", |e| e.parent = Some("menu"));
    menu.set_open(&mut layers, true, true);
    d.active = Some("item");
    let _ = menu.key(&mut layers, &rune::Key::Escape, &[aiden_ui::components::overlay::MenuNav::new("", false)]);
    menu_close(&mut d, &mut menu, &mut layers, "live-app");
    assert_eq!(d.active, Some("live-app"));
}

/// ts: focus that fell back to the app's focus root still returns to the menu's button
#[test]
fn focus_that_fell_back_to_the_apps_focus_root_still_returns_to_the_menus_button() {
    let mut d = menu_doc();
    d.add("app", |e| e.app_root = true);
    let mut layers = LayerStack::new();
    let mut menu = MenuState::new();
    menu.set_open(&mut layers, true, true);
    d.active = Some("app");
    menu_close(&mut d, &mut menu, &mut layers, "live-app");
    assert_eq!(d.active, Some("live-app"));
}

/// ts: an item that opens a dialog leaves focus in the dialog
#[test]
fn an_item_that_opens_a_dialog_leaves_focus_in_the_dialog() {
    let mut d = menu_doc();
    let mut layers = LayerStack::new();
    let mut menu = MenuState::new();
    let mut dialog = DialogState::new();
    menu.set_open(&mut layers, true, true);
    d.active = Some("item");
    dialog.open(&mut layers, Some("live-app"));
    d.add("dialog", |_| {});
    d.add("name", |e| e.parent = Some("dialog"));
    d.active = Some("name");
    menu_close(&mut d, &mut menu, &mut layers, "live-app");
    assert!(d.contains(&"dialog", &d.active.unwrap_or("none")), "focus is on {:?}", d.active);
}
