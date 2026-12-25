//! A picture floating over the chat, under a compact header (`FloatingPlayerFrame` in
//! `renderer/components/device-mini-player.tsx`): the Simulator's mini player and a Bot's computer.
//!
//! Drag the header to move it, drag any edge to resize it, or focus the header and use the arrow
//! keys and plus or minus. The owner keeps the place; this only says what the person asked for.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use rune::{Drag, El, Key, Tx, col, el, icon, row, text};

use crate::{Pal, Type};

/// `z-(--z-overlay)`: above the floating browser, under the app's menus and dialogs.
const PAINT_ORDER: i16 = 49;
/// The edges and corners a resize starts from, by compass name.
const EDGES: [&str; 8] = ["n", "ne", "e", "se", "s", "sw", "w", "nw"];

type OnDrag<S> = Rc<dyn Fn(&mut S, Option<&'static str>, &Drag, &mut Tx)>;
type OnLayoutKey<S> = Rc<dyn Fn(&mut S, &str, bool, &mut Tx) -> bool>;
type OnEscape<S> = Rc<dyn Fn(&mut S, &mut Tx)>;

/// What moving and resizing do; a player without them stays where it is.
pub struct FloatingPlayerPlace<S> {
    /// One pointer step of a move, or of a resize from the named edge.
    pub on_drag: OnDrag<S>,
    /// A key on the focused header (a `KeyboardEvent.key`), and whether Shift was held. Returns
    /// whether it moved or resized the player.
    pub on_key: OnLayoutKey<S>,
}

pub struct FloatingPlayer<'a, S> {
    pub key: String,
    /// What the keys of its parts start with.
    pub prefix: &'a str,
    pub title: &'a str,
    pub label: String,
    pub role_description: &'a str,
    /// Where it sits, in window coordinates: `[x, y, width, height]`.
    pub rect: [f32; 4],
    /// The header's height.
    pub chrome: f32,
    pub place: Option<FloatingPlayerPlace<S>>,
    /// The header's buttons.
    pub buttons: Vec<El>,
    /// What fills the rest.
    pub body: El,
    /// Escape anywhere but in a body that keeps it.
    pub on_escape: OnEscape<S>,
}

/// The `KeyboardEvent.key` of a key that can move or resize the player.
fn layout_key(key: &Key) -> Option<&str> {
    Some(match key {
        Key::Left => "ArrowLeft",
        Key::Right => "ArrowRight",
        Key::Up => "ArrowUp",
        Key::Down => "ArrowDown",
        Key::Text(typed) => typed,
        _ => return None,
    })
}

/// Draws the player.
pub fn floating_player<S: 'static>(player: FloatingPlayer<'_, S>, p: &Pal, t: &Type) -> El {
    let FloatingPlayer { key, prefix, title, label, role_description, rect, chrome, place, buttons, body, on_escape } =
        player;
    let mut handle = row()
        .key(format!("{prefix}-move-handle"))
        .role("group")
        .label(format!("Move {title}"))
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .gap(4.0)
        .items_center();
    let mut grips = Vec::new();
    if let Some(FloatingPlayerPlace { on_drag, on_key }) = place {
        let moved = Rc::clone(&on_drag);
        handle = handle
            .focusable(true)
            .child(icon(&lucide::GRIP_HORIZONTAL, 14.0).color(p.text3))
            .on_drag(move |s: &mut S, drag: &mut Drag, tx: &mut Tx| moved(s, None, drag, tx))
            .on_key(move |s: &mut S, ev, tx| {
                let mods = tx.mods();
                if mods.cmd || mods.alt || mods.ctrl {
                    return false;
                }
                layout_key(&ev.key).is_some_and(|key| on_key(s, key, mods.shift, tx))
            });
        for edge in EDGES {
            let resized = Rc::clone(&on_drag);
            grips.push(resize_grip(prefix, edge, (rect[2], rect[3])).on_drag(
                move |s: &mut S, drag: &mut Drag, tx: &mut Tx| {
                    resized(s, Some(edge), drag, tx);
                },
            ));
        }
    }
    handle = handle.child(text(title.to_owned()).font(t.small_strong).color(p.text).grow(1.0).min_w(0.0).truncate());
    let mut header =
        row().key(format!("{prefix}-header")).w_full().h(chrome).px(6.0).gap(4.0).items_center().child(handle);
    for button in buttons {
        header = header.child(button);
    }
    let mut section = col()
        .key(key)
        .role("region")
        .role_description(role_description)
        .label(label)
        .absolute(rect[0], rect[1])
        .w(rect[2])
        .h(rect[3])
        .min_w(0.0)
        .min_h(0.0)
        .radius(RADII.sheet)
        .fill(p.popover)
        .paint_order(PAINT_ORDER)
        .on_key(move |s: &mut S, ev, tx| {
            if ev.key != Key::Escape {
                return false;
            }
            on_escape(s, tx);
            true
        })
        .child(header)
        .child(body);
    for grip in grips {
        section = section.child(grip);
    }
    for shadow in Pal::shadows(p.elevation.dialog) {
        section = section.box_shadow(shadow);
    }
    section
}

/// An invisible strip over one edge, or a square over one corner, reaching just outside the player.
fn resize_grip(prefix: &str, name: &str, (width, height): (f32, f32)) -> El {
    const STRIP: f32 = 8.0;
    const STRIP_INSET: f32 = 12.0;
    const CORNER: f32 = 16.0;
    const CORNER_OUTSET: f32 = 6.0;
    let along = |size: f32, near: bool, far: bool| {
        if name.len() == 2 {
            (if near { -CORNER_OUTSET } else { size + CORNER_OUTSET - CORNER }, CORNER)
        } else if near || far {
            (if near { -STRIP / 2.0 } else { size - STRIP / 2.0 }, STRIP)
        } else {
            (STRIP_INSET, (size - 2.0 * STRIP_INSET).max(0.0))
        }
    };
    let (x, width) = along(width, name.contains('w'), name.contains('e'));
    let (y, height) = along(height, name.contains('n'), name.contains('s'));
    el().key(format!("{prefix}-resize-{name}")).role("presentation").absolute(x, y).w(width).h(height)
}
