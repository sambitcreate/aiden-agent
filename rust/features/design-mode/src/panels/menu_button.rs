//! A button that opens a menu under it, with one state shared by every such button of a toolbar
//! or panel, so only one of their menus is open at a time.

use std::rc::Rc;

use aiden_ui::components::overlay::{
    MenuEntry, MenuHandlers, MenuItem, MenuKey, MenuNav, MenuState, menu, menu_trigger,
};
use aiden_ui::focus_return::{ClosingFocus, return_closing_focus};
use aiden_ui::layers::LayerStack;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Key, KeyEvent, Tx, el};

/// Which menu is open and where its highlight is.
#[derive(Debug, Clone, Default)]
pub struct ButtonMenus {
    open: Option<String>,
    nav: MenuState,
    layers: LayerStack,
}

impl ButtonMenus {
    /// Whether the menu of `trigger` is open.
    #[must_use]
    pub fn is_open(&self, trigger: &str) -> bool {
        self.open.as_deref() == Some(trigger)
    }

    /// Whether any menu is open.
    #[must_use]
    pub fn any_open(&self) -> bool {
        self.open.is_some()
    }

    /// Closes whatever is open.
    pub fn close(&mut self) {
        self.open = None;
        self.nav.set_open(&mut self.layers, false, false);
    }

    /// Opens the menu of `trigger`, or closes it when it already is.
    pub fn toggle(&mut self, trigger: &str) {
        let opening = !self.is_open(trigger);
        self.close();
        if opening {
            self.open_on(trigger, None);
        }
    }

    fn open_on(&mut self, trigger: &str, highlighted: Option<usize>) {
        self.open = Some(trigger.to_owned());
        self.nav.set_open(&mut self.layers, true, false);
        self.nav.highlighted = highlighted;
    }
}

/// Finds the menus in the host state.
pub type MenuAccess<S> = Rc<dyn Fn(&mut S) -> &mut ButtonMenus>;

/// Runs the chosen item, by its id.
pub type MenuChoose<S> = Rc<dyn Fn(&mut S, &str, &mut Tx)>;

/// Key of the menu `trigger` opens.
#[must_use]
pub fn button_menu_key(trigger: &str) -> String {
    format!("{trigger}-menu")
}

fn entry_item(entry: &MenuEntry) -> Option<&MenuItem> {
    match entry {
        MenuEntry::Item(item)
        | MenuEntry::Checkbox { item, .. }
        | MenuEntry::Radio { item, .. }
        | MenuEntry::Option { item, .. }
        | MenuEntry::Sub { item, .. } => Some(item),
        MenuEntry::Label(_) | MenuEntry::Heading { .. } | MenuEntry::Separator => None,
    }
}

fn menu_key_down<S: 'static>(
    s: &mut S,
    ev: &KeyEvent,
    trigger: &str,
    entries: &[MenuEntry],
    access: &MenuAccess<S>,
    choose: &MenuChoose<S>,
    tx: &mut Tx,
) -> bool {
    let state = access(s);
    let item_key = |row: usize| {
        entries.get(row).and_then(entry_item).map(|item| format!("{}-{}", button_menu_key(trigger), item.id))
    };
    if !state.is_open(trigger) {
        let rows = || (0..entries.len()).filter(|row| entry_item(&entries[*row]).is_some_and(|item| !item.disabled));
        let row = match &ev.key {
            Key::Down | Key::Enter => rows().next(),
            Key::Text(text) if text == " " => rows().next(),
            Key::Up => rows().next_back(),
            _ => return false,
        };
        state.close();
        state.open_on(trigger, row);
        if let Some(key) = row.and_then(item_key) {
            tx.focus(key, true);
        }
        return true;
    }
    let ButtonMenus { nav, layers, .. } = state;
    match nav.key(layers, &ev.key, &MenuNav::of(entries), tx.clock() * 1000.0) {
        MenuKey::Moved => {
            if let Some(key) = nav.highlighted.and_then(item_key) {
                tx.focus(key, true);
            }
            true
        }
        MenuKey::Activate(row) => {
            state.close();
            return_closing_focus(Some(trigger), &ClosingFocus::default(), true, tx);
            if let Some(item) = entries.get(row).and_then(entry_item) {
                choose(s, &item.id, tx);
            }
            true
        }
        MenuKey::Closed => {
            state.close();
            return_closing_focus(Some(trigger), &ClosingFocus::default(), true, tx);
            true
        }
        MenuKey::Kept => true,
        MenuKey::Ignored => false,
    }
}

/// `trigger` (a built button keyed `trigger_key`, whose press toggles the menu) with its menu.
/// Focus returns to the trigger before `choose` runs, so `choose` can move it on.
#[allow(clippy::too_many_arguments, reason = "state, accessor and theme tokens")]
pub fn menu_button<S: 'static>(
    trigger_key: &str,
    trigger: El,
    menu_label: &str,
    entries: Vec<MenuEntry>,
    state: &ButtonMenus,
    access: MenuAccess<S>,
    choose: MenuChoose<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let open = state.is_open(trigger_key);
    let entries: Rc<[MenuEntry]> = entries.into();
    let on_key = {
        let (entries, choose, key) = (Rc::clone(&entries), Rc::clone(&choose), trigger_key.to_owned());
        let access = Rc::clone(&access);
        move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| menu_key_down(s, ev, &key, &entries, &access, &choose, tx)
    };
    let mut root = el().key(format!("{trigger_key}-root")).child(menu_trigger(trigger, open).on_key(on_key.clone()));
    if open {
        let key = trigger_key.to_owned();
        let (on_select, on_hover) = (Rc::clone(&access), Rc::clone(&access));
        root = root.child(
            menu(
                &button_menu_key(trigger_key),
                trigger_key,
                &entries,
                state.nav.highlighted,
                MenuHandlers {
                    select: Rc::new(move |s: &mut S, id: &str, tx: &mut Tx| {
                        on_select(s).close();
                        return_closing_focus(Some(&key), &ClosingFocus::default(), tx.focus_visible(), tx);
                        choose(s, id, tx);
                    }),
                    highlight: Rc::new(move |s: &mut S, row| on_hover(s).nav.hover(row)),
                    dismiss: Box::new(move |s: &mut S, _: &mut Tx| access(s).close()),
                },
                m,
                p,
                t,
            )
            .label(menu_label.to_owned())
            .on_key(on_key),
        );
    }
    root
}
