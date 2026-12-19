//! The open menu or filter list, over everything else.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::Pal;
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, PopupMotion, menu, popup_motion};
use aiden_ui::pal::CLEAR;
use rune::{Align, El, KeyEvent, Side, Tx, col, el, icon, row, text};

use crate::host::{ImagesHost, Look, act};
use crate::state::menu::{MENU_KEY, MenuKind, OpenMenu};

/// Where a right-click's menu hangs from.
const POINT_KEY: &str = "images-menu-point";

pub fn view<H: ImagesHost>(h: &H) -> Option<El> {
    let Look { p, t, m, .. } = h.images_look();
    let ui = h.images();
    let open = ui.menu.as_ref()?;
    let entries = ui.menu_entries();
    let anchor = if open.at.is_some() { POINT_KEY } else { open.trigger.as_str() };
    let content = if let MenuKind::Filter(kind) = open.kind {
        listbox::<H>(h, open, &entries).label(kind.label())
    } else {
        let menu = menu(
            MENU_KEY,
            anchor,
            &entries,
            open.state.highlighted,
            MenuHandlers {
                select: Rc::new(|h: &mut H, id: &str, tx: &mut Tx| act(h, tx, |ui, cx| ui.menu_select(id, cx))),
                highlight: Rc::new(|h: &mut H, row| h.images_parts().0.menu_highlight(row)),
                dismiss: Box::new(|h: &mut H, tx: &mut Tx| act(h, tx, |ui, cx| ui.close_menu(false, cx))),
            },
            &m,
            &p,
            &t,
        );
        match open.kind {
            MenuKind::Card { .. } => menu.anchored(anchor.to_owned(), Side::Bottom, Align::End, 6.0),
            MenuKind::Model { .. } => menu.anchored_unscaled(),
            _ => menu,
        }
    };
    let content = content
        .focusable(true)
        .no_focus_ring()
        .on_key(|h: &mut H, event: &KeyEvent, tx: &mut Tx| act(h, tx, |ui, cx| ui.menu_key(&event.key, cx)));
    let Some((x, y)) = open.at else { return Some(content) };
    Some(el().key("images-menu-layer").absolute(0.0, 0.0).child(el().key(POINT_KEY).absolute(x, y)).child(content))
}

/// A filter's options (`SelectContent`).
fn listbox<H: ImagesHost>(h: &H, open: &OpenMenu, entries: &[MenuEntry]) -> El {
    let Look { p, t, m, viewport } = h.images_look();
    let mut list = col()
        .key(MENU_KEY)
        .role("listbox")
        .min_w(128.0)
        .max_h(viewport.1 * 0.5)
        .radius(RADII.popover)
        .fill(p.popover)
        .padding(4.0)
        .scroll(rune::ScrollSpec::default())
        .anchored(open.trigger.clone(), Side::Bottom, Align::Start, 6.0)
        .raise()
        .modal_tx(true, |h: &mut H, tx: &mut Tx| act(h, tx, |ui, cx| ui.close_menu(true, cx)));
    for shadow in Pal::shadows(p.elevation.popover) {
        list = list.box_shadow(shadow);
    }
    for (index, entry) in entries.iter().enumerate() {
        let MenuEntry::Radio { item, checked } = entry else { continue };
        let lit = open.state.highlighted == Some(index);
        let ink = if lit { p.fill_accent.foreground } else { p.text };
        let id = item.id.clone();
        let mut option = row()
            .key(format!("{MENU_KEY}-{id}"))
            .role("option")
            .label(item.label.clone())
            .focus_selected(*checked)
            .focusable(true)
            .no_focus_ring()
            .items_center()
            .min_h(28.0)
            .pl(28.0)
            .pr(8.0)
            .py(4.0)
            .radius(RADII.menu)
            .fill(if lit { p.fill_accent.rest } else { CLEAR })
            .on_press_tx(move |h: &mut H, tx: &mut Tx| act(h, tx, |ui, cx| ui.menu_select(&id, cx)))
            .on_hover_change(move |h: &mut H, inside: bool, _: &mut Tx| {
                h.images_parts().0.menu_highlight(inside.then_some(index));
            });
        if *checked {
            option = option
                .child(el().absolute(8.0, 0.0).h_full().items_center().child(icon(&lucide::CHECK, 14.0).color(ink)));
        }
        list = list.child(option.child(text(item.label.clone()).font(t.regular).color(ink).nowrap()));
    }
    popup_motion(list, PopupMotion::Popover(Side::Bottom), &m)
}
