//! Small pieces the pages share: the page heading (`.settings-page-heading`, `styles.css:1252`),
//! section headings, Radix-style roving radios and colour helpers.

use std::rc::Rc;

use aiden_theme::ShadowSpec;
use aiden_ui::Pal;
use rune::{El, Key, KeyEvent, Tx, col, el, text};

use crate::{Look, SettingsHost};

/// `.settings-page-heading`: margin 0 4 26; `h1` at `clamp(20, s·1.85, 32)`, 600, −0.025em,
/// line height 1.25; the description `text-small`, secondary, line height 1.5, 6 below.
/// The `<h1>` is programmatically focusable (`tabIndex={-1}`, no focus ring) so closing a compact
/// sidebar drawer can move focus cleanly to the destination heading (#1140).
pub fn page_heading(key: &str, title: &str, description: Option<&str>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut heading = col().key(key.to_owned()).mx(4.0).mb(26.0).child(
        text(title.to_owned())
            .key(format!("{key}-title"))
            .role("heading")
            .level(1)
            .label(title.to_owned())
            .focusable(true)
            .tab_index(-1)
            .no_focus_ring()
            .font(t.settings_h1)
            .color(p.text),
    );
    if let Some(d) = description {
        heading = heading.child(text(d.to_owned()).font(t.small.lh(t.small.size * 1.5)).color(p.text2).mt(6.0).wrap());
    }
    heading
}

/// A section `h2` (`.appearance-theme-section > h2`): `text-strong` 600, margin 0 4 12. The
/// rule sets the size but not the line height, so the heading inherits the body's 1.5 (21 at
/// 14 pt) — not `--text-strong--line-height` (20).
pub fn section_heading(key: &str, title: &str, look: &Look) -> El {
    text(title.to_owned())
        .key(key.to_owned())
        .role("heading")
        .level(2)
        .label(title.to_owned())
        .font(look.t.settings_group.lh(look.t.settings_group.size * 1.5))
        .color(look.p.text)
        .mx(4.0)
        .mb(12.0)
}

/// Adds every render-tier-adapted layer of a `box-shadow` (skipping blurred layers on settled
/// software rendering tiers via [`Pal::apply_shadows`]).
pub fn with_shadows(e: El, p: &Pal, layers: &[ShadowSpec]) -> El {
    p.apply_shadows(e, layers)
}

/// `overflow: hidden` + `box-shadow` on one CSS box: Rune's `clip_rounded` would clip the
/// element's own shadows too, so the shadows go on an unclipped wrapper with the same width and
/// corner radius, and `clipped` (which carries `clip_rounded`) sits inside it.
pub fn shadowed_clip(clipped: El, radius: f32, p: &Pal, layers: &[ShadowSpec]) -> El {
    with_shadows(col().w_full().radius(radius).child(clipped), p, layers)
}

/// Selects a radio value.
pub type SelectValue<S> = Rc<dyn Fn(&mut S, &str, &mut Tx)>;

/// The `SelectValue` of a group that shows `current`: choosing the value already chosen does nothing.
pub(crate) fn on_change<S: 'static>(current: &str, choose: impl Fn(&mut S, &str) + 'static) -> SelectValue<S> {
    let current = current.to_owned();
    Rc::new(move |s: &mut S, value: &str, _tx: &mut Tx| {
        if value != current {
            choose(s, value);
        }
    })
}
/// Opens a Settings section.
pub type SelectSection<S> = Rc<dyn Fn(&mut S, aiden_settings_core::SettingsSection, &mut Tx)>;

/// The key of option `value` in radio group `group`.
pub fn option_key(group: &str, value: &str) -> String {
    format!("{group}-{value}")
}

/// `handleRadioNavigation` (`radio-navigation.ts`): arrows move and select (looping), Home and
/// End jump; focus follows the choice.
pub fn roving<S: 'static>(
    group: &str,
    values: Rc<[String]>,
    index: usize,
    select: SelectValue<S>,
) -> impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static {
    let group: Rc<str> = group.into();
    move |s, ev, tx| {
        let n = values.len();
        if n == 0 || ev.mods.cmd || ev.mods.alt || ev.mods.ctrl {
            return false;
        }
        let next = match ev.key {
            Key::Right | Key::Down => (index + 1) % n,
            Key::Left | Key::Up => (index + n - 1) % n,
            Key::Home => 0,
            Key::End => n - 1,
            _ => return false,
        };
        let value = values[next].clone();
        select(s, &value, tx);
        tx.focus(option_key(&group, &value), true);
        true
    }
}

/// The palette's ink for a selected or resting choice label.
pub fn choice_ink(p: &Pal, checked: bool) -> rune::Color {
    if checked { p.text } else { p.text2 }
}

/// A settings `Field` row (`.settings-page .settings-field`): the `aiden_ui` field with its
/// description wrapping inside its column, as the React description does (`aiden_ui`'s
/// `field` draws it on one line).
pub fn field(
    key: &str,
    label: &str,
    description: Option<&str>,
    control: El,
    layout: aiden_ui::components::settings::FieldLayout,
    look: &Look,
) -> El {
    let title = field_title(None, label, None, look);
    field_titled((key, label), title, description, control, (layout, false), look)
}

/// A Settings field whose label row carries a trailing hint control (`Field`'s `hint` slot,
/// beside the label as `InfoHint` draws it).
pub fn field_with_hint(
    key: &str,
    label: &str,
    description: Option<&str>,
    hint: Option<El>,
    control: El,
    layout: aiden_ui::components::settings::FieldLayout,
    look: &Look,
) -> El {
    let title = field_title(None, label, hint, look);
    field_titled((key, label), title, description, control, (layout, false), look)
}

/// A Settings `FieldSet` (`section.settings-group`: a `text-strong` 600 title, 12 below, over
/// the 72 % popover card with control elevation) whose separators are the reference's absolute
/// `.settings-field::after` line: inset 16, at the row's bottom, with no layout height. The
/// aiden-ui `field_set_with` adds a 1 pt separator row between fields, which pushes every later
/// row down (REQUEST GS-shell); the pages here assemble their groups instead.
pub fn settings_group(key: &str, title: &str, hint: Option<El>, rows: Vec<El>, look: &Look) -> El {
    group_with(key, title, hint, None, rows, look, false)
}

/// [`settings_group`] with a stacked secondary description below the title heading (for
/// multi-sentence section guidance rather than compact inline badges).
pub fn settings_group_described(key: &str, title: &str, description: &str, rows: Vec<El>, look: &Look) -> El {
    group_with(key, title, None, Some(description), rows, look, false)
}

fn group_with(
    key: &str,
    title: &str,
    hint: Option<El>,
    description: Option<&str>,
    rows: Vec<El>,
    look: &Look,
    flow_separators: bool,
) -> El {
    use aiden_theme::generated::SETTINGS;
    use aiden_ui::components::settings::settings_card_fill;
    let (p, t) = (&look.p, &look.t);
    let has_hint = hint.is_some();
    let mut title_row = rune::row()
        .items_center()
        .gap(6.0)
        .child(text(title.to_owned()).role("heading").level(2).font(t.settings_group).color(p.text));
    if let Some(hint) = hint {
        title_row = title_row.child(hint);
    }
    let mut card = p.apply_shadows(
        col().key(format!("{key}-card")).radius(SETTINGS.card_radius).fill(settings_card_fill(p)),
        p.elevation.control,
    );
    let n = rows.len();
    for (i, row_el) in rows.into_iter().enumerate() {
        if i + 1 < n && !flow_separators {
            card = card.child(row_el.child(
                el().pin(Some(SETTINGS.row_inset), None, Some(SETTINGS.row_inset), Some(0.0)).h(1.0).fill(p.separator),
            ));
        } else {
            card = card.child(row_el);
        }
    }
    // `FieldSet` without a title draws no header (and no empty heading).
    if title.is_empty() && !has_hint && description.is_none() {
        return col().key(key.to_owned()).mb(28.0).child(card);
    }
    let mut header = rune::col().mx(4.0).mb(12.0).gap(4.0).child(title_row);
    if let Some(desc) = description {
        header = header.child(text(desc.to_owned()).font(t.small).color(p.text2).wrap());
    }
    col().key(key.to_owned()).mb(28.0).child(header).child(card)
}

/// [`settings_group`] for rows that draw their own in-flow separator (`after:mt-3.5 after:block
/// after:h-px after:bg-separator last:after:hidden`, as `ShortcutRow` and `BuiltInKeyRow` do):
/// the card adds none.
pub fn settings_group_flow(key: &str, title: &str, rows: Vec<El>, look: &Look) -> El {
    group_with(key, title, None, None, rows, look, true)
}

/// The in-flow row separator: `after:mt-3.5 after:block after:h-px after:bg-separator`.
pub fn flow_separator(look: &Look) -> El {
    el().w_full().mt(14.0).h(1.0).fill(look.p.separator)
}

/// A Settings field whose description carries a second, tertiary caption line inside the same
/// description block (`<span class="mt-1 block text-tertiary">`), as the usage-data row does.
pub fn field_with_caption(key: &str, label: &str, description: &str, caption: &str, control: El, look: &Look) -> El {
    use aiden_theme::generated::SETTINGS;
    let (p, t) = (&look.p, &look.t);
    let copy = col()
        .min_w(0.0)
        .child(
            rune::row()
                .items_center()
                .gap(6.0)
                .child(text(label.to_owned()).font(t.strong_plain).color(p.text).min_w(0.0)),
        )
        .child(text(description.to_owned()).font(t.small).color(p.text2).mt(2.0).max_w(544.0).wrap())
        .child(text(caption.to_owned()).font(t.small).color(p.text3).mt(4.0).max_w(544.0).wrap());
    rune::row()
        .key(key.to_owned())
        .role("group")
        .label(label.to_owned())
        .items_center()
        .w_full()
        .px(SETTINGS.row_inset)
        .py(12.0)
        .min_h(64.0)
        .gap(SETTINGS.row_gap)
        .child(copy.grow(1.0))
        .child(rune::row().justify_end().child(control))
}

/// A field's label line: an optional glyph, the label and an optional hint, 6 apart
/// (`inline-flex items-center gap-1.5`).
pub fn field_title(glyph: Option<El>, label: &str, hint: Option<El>, look: &Look) -> El {
    rune::row()
        .items_center()
        .gap(6.0)
        .children(glyph)
        .child(text(label.to_owned()).font(look.t.strong_plain).color(look.p.text).min_w(0.0))
        .children(hint)
}

/// A settings field named `label` under a [`field_title`]. A `Split` field stacks when `narrow`
/// (`<= 540px` of container width).
pub fn field_titled(
    (key, label): (&str, &str),
    title: El,
    description: Option<&str>,
    control: El,
    (layout, narrow): (aiden_ui::components::settings::FieldLayout, bool),
    look: &Look,
) -> El {
    use aiden_theme::generated::SETTINGS;
    use aiden_ui::components::settings::FieldLayout;
    let (p, t) = (&look.p, &look.t);
    let mut copy = col().min_w(0.0).child(title);
    if let Some(d) = description {
        // `mt-0.5 max-w-[34rem] text-small text-secondary`.
        copy = copy.child(text(d.to_owned()).font(t.small).color(p.text2).mt(2.0).max_w(544.0).wrap());
    }
    let base = match layout {
        FieldLayout::Trailing => {
            rune::row().items_center().child(copy.grow(1.0)).child(rune::row().justify_end().child(control))
        }
        // `minmax(0,1fr) minmax(0,1fr)` on wide content; stacks vertically below 540px.
        FieldLayout::Split if narrow => col().gap(8.0).child(copy).child(control.w_full()),
        FieldLayout::Split => rune::row()
            .equal_columns(2)
            .items_center()
            .child(copy)
            // A select/input fills its column itself (`SelectTrigger` is `w-full`); a button or
            // switch keeps its own width at the column's end.
            .child(rune::row().min_w(0.0).justify_end().child(control)),
        FieldLayout::Vertical => col().child(copy).child(control.w_full()),
    };
    base.key(key.to_owned())
        .role("group")
        .label(label.to_owned())
        .w_full()
        .px(SETTINGS.row_inset)
        .py(12.0)
        .min_h(64.0)
        .gap(SETTINGS.row_gap)
}

/// An `InfoHint`: the "About <topic>" button, with `body` in its popover while it is open.
/// Settings keeps one hint open at a time.
pub fn info_hint<H: SettingsHost + 'static>(host: &H, key: &str, topic: &str, body: &str, look: &Look) -> El {
    aiden_ui::components::overlay::info_hint(
        key,
        (topic, body),
        &host.settings_ui().open_hint,
        |h: &mut H| &mut h.settings_ui_mut().open_hint,
        &look.m,
        &look.p,
        &look.t,
    )
}

/// `SettingsDisclosure`'s `description` with an `InfoHint` after its text.
pub fn disclosure_description(copy: &str, hint: Option<El>, look: &Look) -> El {
    let mut line = rune::row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(text(copy.to_owned()).font(look.t.small).color(look.p.text2).min_w(0.0).wrap());
    if let Some(hint) = hint {
        line = line.child(hint);
    }
    line
}

/// `oklch(from var(--support-warning) max(l, 0.8) max(c, 0.15) h / 0.8)`: light schemes darken the
/// tone for text, so the waiting bar lifts it back to an amber (settings.css:606).
pub(crate) fn waiting_amber(tone: rune::Color) -> rune::Color {
    let [l, a, b, _] = tone.to_oklab();
    rune::oklcha(l.max(0.8), a.hypot(b).max(0.15), b.atan2(a).to_degrees(), 0.8)
}

/// `FieldSet` without a title inside a dialog: `rounded-card bg-well` rows with hairlines
/// (the settings card's chrome belongs to the page, `styles.css` `.settings-page`).
pub fn dialog_fields(key: &str, rows: Vec<El>, look: &Look) -> El {
    use aiden_ui::components::settings::field_rows;
    col().key(key.to_owned()).w_full().mb(28.0).child(
        col().w_full().radius(aiden_theme::generated::RADII.card).fill(look.p.well).children(field_rows(rows, &look.p)),
    )
}

/// `FieldSet` inside a dialog: [`dialog_fields`] under its `text-large-strong` title, `gap` over
/// what follows (`mb-5` is 20).
pub fn dialog_field_set(key: &str, title: &str, gap: f32, rows: Vec<El>, look: &Look) -> El {
    let mut set = col().key(format!("{key}-set")).w_full();
    if !title.is_empty() {
        let heading = text(title.to_owned()).role("heading").level(2).font(look.t.large_plain).color(look.p.text);
        set = set.child(rune::row().px(16.0).mb(12.0).child(heading));
    }
    set.child(dialog_fields(key, rows, look).mb(gap))
}

/// `Field` inside a dialog's [`dialog_fields`]; a `Split` control sits at the start of its
/// column, as every control but a full-width one does there.
pub fn dialog_field(
    key: &str,
    (label, hint): (&str, Option<El>),
    description: Option<&str>,
    control: El,
    layout: aiden_ui::components::settings::FieldLayout,
    look: &Look,
) -> El {
    use aiden_ui::components::settings::{Chrome, field_with};
    field_with(key, label, hint, description, control, layout, Chrome::Default, &look.p, &look.t)
}

/// `text-small text-tertiary underline decoration-separator underline-offset-2
/// hover:text-secondary`: a link in running small text.
pub fn quiet_link<S: 'static>(key: &str, label: &str, look: &Look, on_press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    let (p, font) = (&look.p, look.t.small);
    // A 1 px line 2 px under the baseline; the system font's ascent and descent for one unit.
    const ASCENT: f32 = 0.967;
    const DESCENT: f32 = 0.241;
    let top = (font.line_height - font.size * (ASCENT + DESCENT)) / 2.0 + font.size * ASCENT + 2.0;
    rune::row()
        .key(key.to_owned())
        .role("link")
        .label(label.to_owned())
        .focusable(true)
        .radius(aiden_theme::generated::RADII.xs)
        .child(text(label.to_owned()).font(font).color(p.text3).nowrap())
        .child(el().pin(Some(0.0), Some(top), Some(0.0), None).h(1.0).fill(p.separator))
        .on_press(on_press)
        .press_on_return()
}

/// The choices of a select while it is open: a popup beside its trigger (`SelectContent`), one
/// `option` per `(id, label, chosen)`. `open` finds the select's own open flag.
pub fn select_popup<H: SettingsHost + 'static>(
    host: &H,
    (prefix, trigger): (&str, &str),
    options: Vec<(String, String, bool)>,
    open: fn(&mut crate::SettingsUi) -> Option<&mut bool>,
    select: impl Fn(&mut H, &str) + 'static,
    look: &Look,
) -> El {
    use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
    use std::rc::Rc;
    fn close<H: SettingsHost>(host: &mut H, open: fn(&mut crate::SettingsUi) -> Option<&mut bool>) {
        let ui = host.settings_ui_mut();
        ui.select_highlight = None;
        if let Some(open) = open(ui) {
            *open = false;
        }
    }
    let entries: Vec<MenuEntry> = options
        .into_iter()
        .map(|(id, label, checked)| MenuEntry::Option { item: MenuItem::new(&id, &label), checked })
        .collect();
    let back = trigger.to_owned();
    let handlers = MenuHandlers {
        select: Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| {
            close(s, open);
            tx.focus(back.clone(), true);
            select(s, id);
        }),
        highlight: Rc::new(|s: &mut H, row: Option<usize>| s.settings_ui_mut().select_highlight = row),
        dismiss: Box::new(move |s: &mut H, _tx: &mut Tx| close(s, open)),
    };
    menu(prefix, trigger, &entries, host.settings_ui().select_highlight, handlers, &look.m, &look.p, &look.t)
}

/// `ProviderIcon` on its tile (`rounded-control bg-control text-secondary`): the provider's logo,
/// else its initial (`MarkInitial`).
pub fn provider_tile(id: &str, label: &str, (tile, size): (f32, f32), look: &Look) -> El {
    let p = &look.p;
    let ink = aiden_ui::Pal { text: p.text2, ..*p };
    let mark = aiden_provider_prefs::pi_provider_display::resolve_provider_icon_slug(id, None)
        .and_then(|slug| aiden_ui::components::marks::provider_icon(slug, size, &ink))
        .unwrap_or_else(|| {
            let initial: String =
                label.trim().chars().next().map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect());
            rune::el()
                .size(size, size)
                .items_center()
                .justify_center()
                .radius(size * 0.28)
                .fill(p.control)
                .child(rune::text(initial).font(rune::TextStyle::new(size * 0.62, 600.0)).color(p.text2))
        });
    rune::el()
        .size(tile, tile)
        .items_center()
        .justify_center()
        .radius(aiden_theme::generated::RADII.control)
        .fill(p.control)
        .a11y_hidden()
        .child(mark)
}
