//! Shared Bot card chrome (`renderer/components/bots/bot-notice-card.tsx`, `receipt-line.tsx`,
//! `suggestion-card.tsx`, and `approval-card-parts.tsx`'s `AskCard`/`ApprovalActions`).
//!
//! Every one of these cards asks the person for a decision (allow, connect, take over, accept a
//! proposal), so it carries the `"you"` Live guard marker and Aiden Live never presses anything
//! inside it, including menus they open. Status lives in the icon's fill, never in a coloured
//! border.

use crate::components::button::{Button, Size, Variant, action_group, look};
use crate::components::text::{Ink, Step, badge, styled};
use crate::live_guard::live_guard_you;
use crate::pal::Pal;
use crate::shape::ShapeExt;
use crate::typo::Type;
use aiden_theme::generated::RADII;
use rune::{Align, El, HasPopup, Icon, Side, Tx, col, el, icon, row, text};

use crate::components::notice_card::{NoticeCard, NoticeTone, notice_card};

/// A receipt line's trailing action (`ReceiptAction`).
pub struct ReceiptActionSpec {
    pub key: String,
    pub label: String,
    /// A fuller accessible name when the label alone is ambiguous.
    pub aria_label: Option<String>,
    pub disabled: bool,
}

/// What a receipt line's action does.
pub type ReceiptPress<S> = Box<dyn Fn(&mut S, &mut Tx)>;

/// `ReceiptLine`: one quiet, centred line for something that already happened, with its trailing
/// links separated by `·`.
pub fn receipt_line<S: 'static>(
    key: &str,
    icon_glyph: Option<&'static Icon>,
    text_content: &str,
    actions: Vec<(ReceiptActionSpec, Option<ReceiptPress<S>>)>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = row().key(key).flex_wrap().items_center().justify_center().gap(6.0).py(4.0).min_w(0.0);
    if let Some(glyph) = icon_glyph {
        root = root.child(el().a11y_hidden().child(icon(glyph, 14.0).color(p.text3)));
    }
    root = root.child(styled(text_content, Step::Small, Ink::Tertiary, p, t));
    for (spec, on_press) in actions {
        root = root.child(text("·").font(t.small).color(p.text3));
        let label = spec.aria_label.clone().unwrap_or_else(|| spec.label.clone());
        let mut button = Button::<S>::new(spec.key, spec.label)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .aria_label(label)
            .disabled(spec.disabled);
        if let Some(handler) = on_press {
            button = button.on_press(move |s: &mut S, tx: &mut Tx| handler(s, tx));
        }
        root = root.child(button.build(p, t));
    }
    root
}

/// `SuggestionCard`: a Bot's offer to add a routine, skill or lesson, with Not now and Add.
#[allow(clippy::too_many_arguments)]
pub fn suggestion_card<S: 'static>(
    key: &str,
    label: &str,
    icon_glyph: &'static Icon,
    title: &str,
    body: Option<El>,
    busy: bool,
    adding: bool,
    on_add: impl Fn(&mut S, &mut Tx) + 'static,
    on_not_now: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let not_now = Button::<S>::new(format!("{key}-not-now"), "Not now")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .disabled(busy)
        .on_press(move |s: &mut S, tx: &mut Tx| on_not_now(s, tx))
        .build(p, t);
    let add_label = if adding { "Adding…" } else { "Add" };
    let add = Button::<S>::new(format!("{key}-add"), add_label)
        .variant(Variant::Accent)
        .size(Size::Small)
        .disabled(busy)
        .on_press(move |s: &mut S, tx: &mut Tx| on_add(s, tx))
        .build(p, t);
    let mut card = NoticeCard::new(key, label, title).icon(icon_glyph, NoticeTone::Neutral);
    card.body = body;
    card.actions = vec![not_now, add];
    notice_card(card, p, t)
}

/// The ask card's frame for cards that ask like tool approvals: a large avatar/icon tile, an
/// optional quiet eyebrow, the question, the body, and Deny/Allow at the foot. Marked `"you"`.
#[allow(clippy::too_many_arguments)]
pub fn ask_card(
    key: &str,
    label: &str,
    tile: El,
    eyebrow: Option<String>,
    title: El,
    body: Option<El>,
    error: Option<&str>,
    actions: El,
    p: &Pal,
    t: &Type,
) -> El {
    // `mt-2.5` under the tile; the eyebrow and the question are one block.
    let mut words = col().items_center().w_full().min_w(0.0);
    if let Some(eyebrow) = eyebrow {
        words = words.child(styled(eyebrow, Step::Small, Ink::Tertiary, p, t).wrap().align(Align::Center));
    }
    let top = col().items_center().w_full().min_w(0.0).gap(10.0).child(tile).child(words.child(title));
    let mut root = col()
        .key(key)
        .role("group")
        .label(label)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .squircle(RADII.composer)
        .fill(p.popover)
        .padding(16.0)
        .child(top);
    // `approval-shell composer-shell shadow-composer`.
    for shadow in p.elevation.composer {
        root = root.box_shadow(crate::pal::to_shadow(shadow));
    }
    if let Some(body) = body {
        root = root.child(body);
    }
    if let Some(error) = error {
        root = root.child(styled(error, Step::Small, Ink::Red, p, t).role("alert").mt(6.0).w_full().justify_center());
    }
    root = root.child(actions);
    live_guard_you(root)
}

/// `.approval-well`: the review box inside an ask card (its radius is the card's less its padding).
pub fn ask_well(p: &Pal) -> El {
    col().w_full().min_w(0.0).squircle(RADII.composer - 16.0).fill(p.well).px(16.0).py(12.0)
}

/// `ApprovalIconTile`: the accent squircle tile at the top of an ask card.
pub fn ask_icon_tile(glyph: &'static Icon, p: &Pal) -> El {
    el().size(44.0, 44.0)
        .squircle(14.0)
        .fill(p.fill_accent.rest)
        .items_center()
        .justify_center()
        .a11y_hidden()
        .child(icon(glyph, 20.0).color(p.fill_accent.foreground))
}

/// `ApprovalActions`: Deny and Allow as two equal large buttons. `more`, the chevron that opens
/// the broader ways to allow, joins the allow button; `hints` are the two buttons' keys.
pub fn ask_actions<S: 'static>(
    key: &str,
    deny: Button<S>,
    allow: Option<Button<S>>,
    more: Option<Button<S>>,
    hints: Option<(&str, &str)>,
    p: &Pal,
    t: &Type,
) -> El {
    // `ml-1.5 font-normal opacity-65`, beside the label.
    let hint = |button: El, keys: Option<&str>, variant: Variant| match keys {
        Some(keys) => {
            let ink = look(p, variant, false).ink;
            let font = rune::TextStyle { weight: 400.0, ..t.button };
            let ink = ink.alpha(ink.a * 0.65);
            let mut line = row().ml(6.0).items_center().a11y_hidden();
            for key in keys.chars() {
                let mut font = font;
                if cfg!(target_os = "macos") && key == '↩' {
                    // The system font has no ↩: Chromium takes Lucida Grande's, Rune's own choice is a tiny one.
                    font.family = rune::Family::Named("Lucida Grande");
                }
                line = line.child(text(key.to_string()).font(font).color(ink).nowrap());
            }
            button.child(line)
        }
        None => button,
    };
    let deny = deny.variant(Variant::Filled).size(Size::Large).build(p, t).grow(1.0).w(0.0).min_w(0.0);
    let out = row().key(key.to_owned()).w_full().gap(8.0).mt(14.0);
    let out = out.child(hint(deny, hints.map(|keys| keys.0), Variant::Filled));
    let Some(allow) = allow.map(|button| button.variant(Variant::Accent).size(Size::Large)) else { return out };
    let Some(more) = more else {
        let allow = allow.build(p, t).grow(1.0).w(0.0).min_w(0.0);
        return out.child(hint(allow, hints.map(|keys| keys.1), Variant::Accent));
    };
    // The chevron is split off by `border-l border-fill-accent-foreground/25`.
    let divider = p.fill_accent.foreground;
    let more = more
        .variant(Variant::Accent)
        .size(Size::Large)
        .icon(&aiden_icons::lucide::CHEVRON_DOWN)
        .icon_size(16.0)
        .icon_only()
        .flat()
        .build(p, t)
        .has_popup(HasPopup::Menu)
        .w(40.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], divider.alpha(divider.a * 0.25));
    let allow = hint(allow.flat().build(p, t).grow(1.0).min_w(0.0), hints.map(|keys| keys.1), Variant::Accent);
    out.child(action_group(p, format!("{key}-allow"), allow, more).grow(1.0).w(0.0).min_w(0.0))
}

/// `DropdownMenuItem`: one row of a [`popup_menu`], lit while the pointer or the keyboard is on it,
/// with an optional quiet second line.
pub fn popup_menu_row<S: 'static>(
    key: impl Into<String>,
    label: &str,
    hint: Option<&str>,
    danger: bool,
    p: &Pal,
    t: &Type,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let (lit, ink) = if danger { (p.fill_danger, p.support[0].fill) } else { (p.fill_accent, p.text) };
    let mut row_el = col()
        .key(key.into())
        .role("menuitem")
        .label(label.to_owned())
        .focusable(true)
        .no_focus_ring()
        .hover_group()
        .w_full()
        .justify_center()
        .min_h(28.0)
        .px(8.0)
        .py(if hint.is_some() { 6.0 } else { 4.0 })
        .radius(RADII.menu)
        .hover_fill(lit.rest)
        .focus_fill(lit.rest)
        .child(text(label.to_owned()).font(t.regular).color(ink).group_color(lit.foreground));
    if let Some(hint) = hint {
        row_el = row_el
            .description(hint.to_owned())
            .child(text(hint.to_owned()).font(t.small).color(p.text3).group_color(lit.foreground).wrap());
    }
    row_el.on_press(on_press).press_on_return()
}

/// The line between two groups of a [`popup_menu`].
pub fn popup_menu_separator(p: &Pal) -> El {
    el().role("separator").h(1.0).my(4.0).w_full().fill(p.separator)
}

/// One remember option in `ApprovalActions`' chevron menu (`Always for this folder`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RememberOption {
    pub key: String,
    pub label: String,
    /// One line on what it covers and where to undo it.
    pub hint: String,
}

/// `DropdownMenuContent`'s frame: floats beside its trigger with the popover shadow, and closes on
/// Escape or a press outside, handing focus back to the trigger.
pub fn popup_menu<S: 'static>(
    menu: El,
    anchor: &str,
    side: Side,
    align: Align,
    p: &Pal,
    dismiss: impl Fn(&mut S) + 'static,
) -> El {
    let trigger = anchor.to_owned();
    let mut menu = menu
        .min_w(192.0)
        .padding(4.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .anchored(anchor.to_owned(), side, align, 6.0)
        .raise()
        // In a chat whose rows change at once, its menu still comes and goes on its own motion.
        .animated_changes()
        .modal_tx(true, move |s: &mut S, tx: &mut Tx| {
            dismiss(s);
            tx.focus(trigger.clone(), tx.focus_visible());
        });
    for shadow in p.elevation.popover {
        menu = menu.box_shadow(crate::pal::to_shadow(shadow));
    }
    menu
}

/// A `Badge` with the green Connected state (used by connect cards).
pub fn connected_badge(p: &Pal, t: &Type) -> El {
    badge("Connected ✓", crate::components::text::BadgeColor::Green, false, p, t)
}

/// The accent button used by pending decisions.
pub fn accent_button<S: 'static>(
    key: impl Into<String>,
    label: impl Into<String>,
    aria: Option<String>,
    disabled: bool,
    p: &Pal,
    t: &Type,
) -> Button<S> {
    let mut b = Button::new(key, label).variant(Variant::Accent).size(Size::Small).disabled(disabled);
    if let Some(aria) = aria {
        b = b.aria_label(aria);
    }
    let _ignored = (p, t);
    b
}
