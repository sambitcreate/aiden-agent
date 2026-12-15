//! The drawer's shared controls: switches, segmented choices and selects whose handlers reach the
//! host's `Tx`, since every one of them starts a device action.

use std::rc::Rc;

use aiden_theme::generated::RADII;
use aiden_ui::components::controls::{option_key, switch};
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use aiden_ui::components::{DISABLED_OPACITY, SelectHandler};
use aiden_ui::focus::FocusExt;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Key, Tx, col, el, row, text};

use crate::host::{DevicesHost, ToolsSelect};

/// The shared switch, with a handler that can start work.
pub(crate) fn tx_switch<H: 'static>(
    key: &str,
    label: &str,
    (on, disabled): (bool, bool),
    toggle: impl Fn(&mut H, &mut Tx) + 'static,
    p: &Pal,
) -> El {
    let control = switch(key, label, on, |_: &mut H| {}, p).on_press_tx(toggle);
    if disabled { control.opacity(DISABLED_OPACITY).disabled(true) } else { control }
}

/// The shared segmented control, with a handler that can start work. Nothing is checked while the
/// device has not reported a value.
pub(crate) fn tx_segmented<H: 'static>(
    key: &str,
    label: &str,
    options: &[(&'static str, &'static str)],
    (value, disabled): (Option<&str>, bool),
    select: SelectHandler<H>,
    (p, t): (&Pal, &Type),
) -> El {
    let values: Rc<[&'static str]> = options.iter().map(|(value, _)| *value).collect();
    let mut track = row()
        .key(key.to_owned())
        .role("radiogroup")
        .label(label.to_owned())
        .radius(RADII.control)
        .fill(p.control)
        .padding(2.0)
        .gap(2.0)
        .focus_group();
    for (index, (id, name)) in options.iter().copied().enumerate() {
        let checked = value == Some(id);
        let press = select.clone();
        let roving = select.clone();
        let values = values.clone();
        let group = key.to_owned();
        let mut item = el()
            .key(option_key(key, id))
            .role("radio")
            .label(name)
            .checked(checked)
            .focus_selected(checked)
            .focusable(!disabled)
            .h(24.0)
            .px(8.0)
            .items_center()
            .justify_center()
            .radius(RADII.menu)
            .focus_default(p)
            .child(text(name).font(t.small_strong).color(if checked { p.text } else { p.text2 }));
        if checked {
            item = item.fill(p.popover);
        }
        if disabled {
            item = item.disabled(true);
        } else {
            item = item
                .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                    if !checked {
                        press(h, id, tx);
                    }
                })
                .on_key(move |h: &mut H, ev, tx: &mut Tx| {
                    if ev.mods.cmd || ev.mods.alt || ev.mods.ctrl {
                        return false;
                    }
                    let count = values.len();
                    let next = match ev.key {
                        Key::Right | Key::Down => (index + 1) % count,
                        Key::Left | Key::Up => (index + count - 1) % count,
                        Key::Home => 0,
                        Key::End => count - 1,
                        _ => return false,
                    };
                    roving(h, values[next], tx);
                    tx.focus(option_key(&group, values[next]), true);
                    true
                });
        }
        track = track.child(item);
    }
    if disabled { track.opacity(DISABLED_OPACITY).disabled(true) } else { track }
}

/// One select of the drawer: its trigger, and its options while open.
pub(crate) struct DrawerSelect<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub which: ToolsSelect,
    /// `(value, label)` pairs.
    pub options: Vec<(&'static str, &'static str)>,
    pub value: Option<&'a str>,
    pub placeholder: &'a str,
    pub disabled: bool,
}

pub(crate) fn drawer_select<H: DevicesHost>(host: &H, select: &DrawerSelect<'_>, choose: SelectHandler<H>) -> El {
    let (p, t, reduced) = host.devices_kit();
    let ui = host.devices_ui();
    let which = select.which;
    let open = ui.tools.open_select == Some(which) && !select.disabled;
    let shown = select.options.iter().find(|(value, _)| select.value == Some(*value));
    let shown = shown.map_or(select.placeholder, |(_, label)| *label);
    let trigger = select_trigger::<H>(
        select.key,
        select.label,
        shown,
        open,
        (SelectSize::Small, select.disabled),
        move |h| {
            let ui = h.devices_ui_mut();
            ui.tools.open_select = if ui.tools.open_select == Some(which) { None } else { Some(which) };
            ui.menu_highlight = None;
        },
        &p,
        &t,
    );
    let mut group = col().child(trigger);
    if open {
        let entries: Vec<MenuEntry> = select
            .options
            .iter()
            .map(|(value, label)| MenuEntry::Radio {
                item: MenuItem::new(value, label),
                checked: select.value == Some(*value),
            })
            .collect();
        let handlers = MenuHandlers {
            select: Rc::new(move |h: &mut H, id: &str, tx: &mut Tx| {
                h.devices_ui_mut().tools.open_select = None;
                choose(h, id, tx);
            }),
            highlight: Rc::new(|h: &mut H, row| h.devices_ui_mut().menu_highlight = row),
            dismiss: Box::new(|h: &mut H, _tx| h.devices_ui_mut().tools.open_select = None),
        };
        group = group.child(menu::<H>(
            &format!("{}-options", select.key),
            select.key,
            &entries,
            ui.menu_highlight,
            handlers,
            &Motion::new(reduced),
            &p,
            &t,
        ));
    }
    group
}

/// Keeps text for assistive technology without drawing it.
pub(crate) fn sr_only(line: El) -> El {
    line.absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0)
}
