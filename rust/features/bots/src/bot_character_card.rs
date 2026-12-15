//! The colour and shape rows for a Bot's character (`renderer/main/bots/bot-character-card.tsx`):
//! `BotLookPicker` for the New bot dialog and the side panel's avatar popover. Selection is a
//! check or a soft fill, never a border.

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::focus::FocusExt;
use aiden_ui::shape::ShapeExt;
use aiden_ui::{Pal, Type};
use rune::{Color, El, Key, KeyEvent, Tx, col, el, icon, row};

use crate::bot_avatar::{SelectedAvatarShape, avatar_face, bot_avatar_face_color};
use crate::sprite::{BotAvatar, BotAvatarColor, BotAvatarShape, BotAvatarState};

/// Marker for a radio's roving `tabindex` (`0` on the selected choice, `-1` otherwise).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LookRadioTabIndex(pub i32);

/// Marker for the selected colour's check glyph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectedColorCheck;

fn hex(value: &str) -> Color {
    rune_core::color::hex(value).unwrap_or(Color::TRANSPARENT)
}

fn color_key(color: BotAvatarColor) -> String {
    format!("bot-look-colour-{}", color.as_str())
}

fn shape_key(shape: BotAvatarShape) -> String {
    format!("bot-look-shape-{}", shape.as_str())
}

const DISABLED_OPACITY: f32 = 0.45;

fn rove_key<T: Copy>(values: &'static [T], index: usize, step: isize) -> T {
    let next = (index as isize + step).rem_euclid(values.len() as isize) as usize;
    values[next]
}

/// `BotLookPicker`: the colour and shape radio groups. A change calls `on_change` only when the
/// character actually changes; arrow keys rove within each group and select, focusing the next
/// radio like a native group.
pub fn bot_look_picker<S: 'static>(
    avatar: &BotAvatar,
    disabled: bool,
    on_change: impl Fn(&mut S, BotAvatar) + Clone + 'static,
    p: &Pal,
    _t: &Type,
) -> El {
    let current = avatar.resolve();

    // ---- Colour radios: one tab stop, arrows move and select.
    let mut colours =
        row().key("bot-look-colours").role("radiogroup").label("Colour").flex_wrap().gap(8.0).focus_group();
    let color_values: &'static [BotAvatarColor; 12] = &BotAvatarColor::ALL;
    for (index, color) in BotAvatarColor::ALL.into_iter().enumerate() {
        let checked = current.color == color;
        let shape = current.shape;
        let change = on_change.clone();
        let key = color_key(color);
        let mut radio = el()
            .key(key.clone())
            .role("radio")
            .label(color.label())
            .checked(checked)
            .focus_selected(checked)
            .tab_index(if checked { 0 } else { -1 })
            .data(LookRadioTabIndex(if checked { 0 } else { -1 }))
            .size(32.0, 32.0)
            .items_center()
            .justify_center()
            .squircle(RADII.pill)
            .fill(hex(color.hex()))
            .focus_default(p);
        if checked {
            radio = radio.child(
                icon(&lucide::CHECK, 16.0).color(bot_avatar_face_color()).a11y_hidden().data(SelectedColorCheck),
            );
        }
        if disabled {
            radio = radio.focusable(false).disabled(true).opacity(DISABLED_OPACITY);
        } else {
            let change_click = change.clone();
            radio = radio.focusable(true).on_press(move |s: &mut S| {
                if color != current.color {
                    change_click(s, BotAvatar::new(shape, color));
                }
            });
            let change_key = change;
            radio = radio.on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                let step: isize = match ev.key {
                    Key::Right | Key::Down => 1,
                    Key::Left | Key::Up => -1,
                    _ => return false,
                };
                let next = rove_key(color_values, index, step);
                change_key(s, BotAvatar::new(shape, next));
                tx.focus(color_key(next), true);
                true
            });
        }
        colours = colours.child(radio);
    }

    // ---- Shape radios: each drawn in the current colour.
    let mut shapes = row().key("bot-look-shapes").role("radiogroup").label("Shape").flex_wrap().gap(4.0).focus_group();
    let shape_values: &'static [BotAvatarShape; 8] = &BotAvatarShape::ALL;
    for (index, shape) in BotAvatarShape::ALL.into_iter().enumerate() {
        let checked = current.shape == shape;
        let color = current.color;
        let change = on_change.clone();
        let mut radio = el()
            .key(shape_key(shape))
            .role("radio")
            .label(shape.label())
            .checked(checked)
            .focus_selected(checked)
            .tab_index(if checked { 0 } else { -1 })
            .data(LookRadioTabIndex(if checked { 0 } else { -1 }))
            .size(40.0, 40.0)
            .items_center()
            .justify_center()
            .radius(RADII.control)
            .padding(6.0)
            .hover_fill(p.list_hover)
            .focus_default(p);
        if checked {
            radio = radio.fill(p.list_selection);
        }
        let mut preview = avatar_face(BotAvatar::new(shape, color), false, BotAvatarState::Idle);
        if checked {
            preview = preview.data(SelectedAvatarShape);
        }
        radio = radio.child(preview);
        if disabled {
            radio = radio.focusable(false).disabled(true).opacity(DISABLED_OPACITY);
        } else {
            let change_click = change.clone();
            radio = radio.focusable(true).on_press(move |s: &mut S| {
                if shape != current.shape {
                    change_click(s, BotAvatar::new(shape, color));
                }
            });
            let change_key = change;
            radio = radio.on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                let step: isize = match ev.key {
                    Key::Right | Key::Down => 1,
                    Key::Left | Key::Up => -1,
                    _ => return false,
                };
                let next = rove_key(shape_values, index, step);
                change_key(s, BotAvatar::new(next, color));
                tx.focus(shape_key(next), true);
                true
            });
        }
        shapes = shapes.child(radio);
    }

    col().key("bot-look-picker").gap(12.0).child(colours).child(shapes)
}
