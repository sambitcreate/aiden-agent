//! The shell's menus: one open at a time, drawn with `aiden_ui`'s menu, driven from the keyboard
//! (Radix's arrows, Home/End, typeahead, Enter, Escape, Tab kept) and from the pointer, returning
//! focus to the trigger when they close without an action that moves it.

use std::rc::Rc;

use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuKey, MenuNav, menu};
use rune::{El, Tx};

use crate::host::{OpenMenu, ShellUiAccess};
use crate::look::Look;
use crate::overflow::{OverflowPlacement, TriggerRect, overflow_menu_placement, place_overflow_menu};

/// What choosing an item does.
pub type MenuSelect<H> = Rc<dyn Fn(&mut H, &str, &mut Tx)>;

/// The ids of `entries`' rows, by index (labels and separators have none).
pub fn entry_ids(entries: &[MenuEntry]) -> Vec<Option<String>> {
    entries
        .iter()
        .map(|e| match e {
            MenuEntry::Item(i)
            | MenuEntry::Checkbox { item: i, .. }
            | MenuEntry::Radio { item: i, .. }
            | MenuEntry::Option { item: i, .. }
            | MenuEntry::Sub { item: i, .. } => Some(i.id.clone()),
            MenuEntry::Label(_) | MenuEntry::Separator => None,
        })
        .collect()
}

/// Opens `menu` from its trigger. A keyboard open highlights and focuses the first item; a
/// pointer open focuses the menu itself.
pub fn open_menu<H: ShellUiAccess>(
    s: &mut H,
    menu: OpenMenu,
    menu_key: &str,
    first_item: Option<&str>,
    keyboard: bool,
    tx: &mut Tx,
) {
    s.ui_mut().open_menu(menu, keyboard);
    match (keyboard, first_item) {
        (true, Some(first)) => tx.focus_when_shown(format!("{menu_key}-{first}"), true),
        _ => tx.focus_when_shown(menu_key.to_owned(), false),
    }
}

/// Where a sidebar overflow menu goes: beside its trigger, just past the sidebar's edge.
pub fn sidebar_placement(trigger: Option<[f32; 4]>, sidebar_right: f32, viewport_h: f32) -> Option<OverflowPlacement> {
    trigger.map(|r| overflow_menu_placement(TriggerRect::from_layout(r), sidebar_right, viewport_h))
}

/// A pointer enter/leave over a menu row.
pub type MenuHover<H> = Rc<dyn Fn(&mut H, Option<usize>)>;

/// A key action on an open menu.
pub type MenuAction<H> = Rc<dyn Fn(&mut H, &mut Tx)>;

/// How a menu that nests (Radix `Sub`) shares the shell's one menu state with its submenu.
pub struct SubmenuWiring<H> {
    /// The highlight drawn instead of the shared one: `Some(None)` for a parent whose submenu is
    /// open (its trigger stays lit through `MenuEntry::Sub { open }`).
    pub highlighted: Option<Option<usize>>,
    /// Pointer enter/leave over a row, in place of the shared highlight (a parent whose submenu
    /// is open closes it when another row is hovered).
    pub hover: Option<MenuHover<H>>,
    /// ArrowLeft in a submenu: back to its trigger in the parent (Radix `SubContent`).
    pub back: Option<MenuAction<H>>,
}

impl<H> Default for SubmenuWiring<H> {
    fn default() -> Self {
        Self { highlighted: None, hover: None, back: None }
    }
}

/// The open menu, keyed `key`, anchored to `trigger`. Choosing an item closes the menu and runs
/// `select`; Escape, an outside press or Tab-less dismissal return focus to the trigger.
#[allow(clippy::too_many_arguments, reason = "the menu's parts")]
pub fn shell_menu<H: ShellUiAccess>(
    s: &H,
    key: &str,
    trigger: &str,
    label: &str,
    entries: Vec<MenuEntry>,
    placement: Option<OverflowPlacement>,
    select: MenuSelect<H>,
    look: &Look,
) -> El {
    shell_menu_nested(s, key, trigger, label, entries, placement, select, SubmenuWiring::default(), look)
}

/// [`shell_menu`] for a menu with a submenu, or a submenu itself: ArrowRight (like Enter) on a
/// highlighted `MenuEntry::Sub` row runs `select` for it, which opens the submenu; `wiring`
/// overrides the highlight and hover and handles ArrowLeft.
#[allow(clippy::too_many_arguments, reason = "the menu's parts")]
pub fn shell_menu_nested<H: ShellUiAccess>(
    s: &H,
    key: &str,
    trigger: &str,
    label: &str,
    entries: Vec<MenuEntry>,
    placement: Option<OverflowPlacement>,
    select: MenuSelect<H>,
    wiring: SubmenuWiring<H>,
    look: &Look,
) -> El {
    let subs: Rc<Vec<bool>> = Rc::new(entries.iter().map(|e| matches!(e, MenuEntry::Sub { .. })).collect());
    let ids = Rc::new(entry_ids(&entries));
    let nav_labels: Rc<Vec<(String, bool)>> =
        Rc::new(entries.iter().map(|e| (e.label().to_owned(), !e.navigable())).collect());
    let highlighted = wiring.highlighted.unwrap_or(s.ui().menu_state.highlighted);
    let return_target = s.ui().menu_return.clone().unwrap_or_else(|| trigger.to_owned());
    let pick = select.clone();
    let handlers = MenuHandlers {
        select: Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| {
            s.ui_mut().close_menu();
            pick(s, id, tx);
        }),
        highlight: match wiring.hover {
            Some(hover) => hover,
            None => Rc::new(|s: &mut H, row: Option<usize>| s.ui_mut().menu_state.hover(row)),
        },
        dismiss: {
            let return_target = return_target.clone();
            Box::new(move |s: &mut H, tx: &mut Tx| {
                s.ui_mut().close_menu();
                tx.return_focus(return_target.clone(), tx.focus_visible());
            })
        },
    };
    let mut m = menu(key, trigger, &entries, highlighted, handlers, &look.m, &look.p, &look.t).label(label);
    if let Some(placement) = placement {
        m = place_overflow_menu(m, trigger, placement);
    }
    let menu_key = key.to_owned();
    let back = wiring.back;
    m.focusable(true).no_focus_ring().on_key(move |s: &mut H, ev, tx| {
        match ev.key {
            // Radix `SubTrigger`: ArrowRight opens the submenu from its highlighted trigger.
            rune::Key::Right => {
                let Some(i) = s.ui().menu_state.highlighted.filter(|i| subs.get(*i) == Some(&true)) else {
                    return false;
                };
                if let Some(Some(id)) = ids.get(i) {
                    let id = id.clone();
                    s.ui_mut().close_menu();
                    select(s, &id, tx);
                }
                return true;
            }
            // Radix `SubContent`: ArrowLeft closes the submenu back to its trigger.
            rune::Key::Left => {
                let Some(back) = &back else { return false };
                back(s, tx);
                return true;
            }
            _ => {}
        }
        let rows: Vec<MenuNav<'_>> = nav_labels.iter().map(|(l, d)| MenuNav::new(l, *d)).collect();
        let ui = s.ui_mut();
        match ui.menu_state.key(&mut ui.layers, &ev.key, &rows) {
            MenuKey::Ignored => false,
            MenuKey::Moved => {
                if let Some(Some(id)) = ui.menu_state.highlighted.and_then(|i| ids.get(i)) {
                    tx.focus(format!("{menu_key}-{id}"), true);
                }
                true
            }
            MenuKey::Activate(i) => {
                s.ui_mut().close_menu();
                if let Some(Some(id)) = ids.get(i) {
                    let id = id.clone();
                    select(s, &id, tx);
                }
                true
            }
            MenuKey::Closed => {
                s.ui_mut().close_menu();
                tx.return_focus(return_target.clone(), true);
                true
            }
            MenuKey::Kept => true,
        }
    })
}
