//! The editor's fields: text access, selects, rows and small lines of copy.

use std::rc::Rc;

use aiden_theme::generated::RADII;
use aiden_ui::components::field::{SelectSize, select_trigger_with_mark};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use aiden_ui::components::settings::{Chrome, FieldLayout, field};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, icon, row, text};

use super::{EditorAction, EditorSelect, ScheduledEditorState};
use crate::host::{ScheduledLook, ScheduledViewHost};

pub(super) fn editor_mut<H: ScheduledViewHost>(h: &mut H) -> &mut ScheduledEditorState {
    h.scheduled_view_state_mut().editor.get_or_insert_with(ScheduledEditorState::default)
}

macro_rules! text_field {
    ($access:ident, $focus:ident, $field:ident, $tag:literal) => {
        pub(super) fn $access<H: ScheduledViewHost>(h: &mut H) -> &mut TextEdit {
            &mut editor_mut(h).$field
        }
        pub(super) fn $focus<H: ScheduledViewHost>(h: &mut H, on: bool) {
            let ed = editor_mut(h);
            if on {
                ed.focused = Some($tag);
            } else if ed.focused == Some($tag) {
                ed.focused = None;
            }
        }
    };
}

text_field!(name_access, name_focus, name, "name");
text_field!(prompt_access, prompt_focus, prompt, "prompt");
text_field!(script_access, script_focus, script, "script");
text_field!(cron_access, cron_focus, custom_cron, "cron");
text_field!(minutes_access, minutes_focus, minutes, "minutes");
text_field!(url_access, url_focus, watch_url, "url");
text_field!(sender_access, sender_focus, sender, "sender");
text_field!(subject_access, subject_focus, subject, "subject");
text_field!(look_access, look_focus, look_ahead, "look");
text_field!(tz_access, tz_focus, calendar_timezone, "tz");
text_field!(link_filters_access, link_filters_focus, link_filters, "link_filters");
text_field!(link_fields_access, link_fields_focus, link_fields, "link_fields");
text_field!(link_dedupe_access, link_dedupe_focus, link_dedupe, "link_dedupe");
text_field!(link_signature_access, link_signature_focus, link_signature, "link_signature");
text_field!(run_at_access, run_at_focus, run_at, "run_at");
text_field!(expires_access, expires_focus, expires_at, "expires_at");
text_field!(check_code_access, check_code_focus, check_code, "check_code");
text_field!(check_args_access, check_args_focus, check_args, "check_args");
text_field!(mcp_event_access, mcp_event_focus, mcp_event, "mcp_event");
text_field!(mcp_uri_access, mcp_uri_focus, mcp_uri, "mcp_uri");
text_field!(mcp_filter_access, mcp_filter_focus, mcp_filter, "mcp_filter");
text_field!(precheck_code_access, precheck_code_focus, precheck_code, "precheck_code");
text_field!(precheck_args_access, precheck_args_focus, precheck_args, "precheck_args");

/// One select option: value, label, an optional leading icon, and whether it can be chosen now.
pub(super) struct Opt {
    pub value: String,
    pub label: String,
    pub icon: Option<&'static rune::Icon>,
    /// The provider whose mark the trigger shows before the chosen words, as (id, label).
    pub provider: Option<(String, String)>,
    pub disabled: bool,
}

/// `ProviderIcon className="size-4 text-secondary"`: the provider's logo, else its initial.
fn provider_mark(id: &str, label: &str, look: &ScheduledLook) -> El {
    const SIZE: f32 = 16.0;
    let ink = aiden_ui::Pal { text: look.p.text2, ..look.p };
    aiden_provider_prefs::pi_provider_display::resolve_provider_icon_slug(id, None)
        .and_then(|slug| aiden_ui::components::marks::provider_icon(slug, SIZE, &ink))
        .unwrap_or_else(|| {
            let initial: String =
                label.trim().chars().next().map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect());
            row()
                .size(SIZE, SIZE)
                .items_center()
                .justify_center()
                .radius(SIZE * 0.28)
                .fill(look.p.control)
                .child(text(initial).font(rune::TextStyle::new(SIZE * 0.62, 600.0)).color(look.p.text2))
        })
        .key(format!("provider-icon-{id}"))
}

pub(super) fn opt(value: impl Into<String>, label: impl Into<String>) -> Opt {
    Opt { value: value.into(), label: label.into(), icon: None, provider: None, disabled: false }
}

/// Where the form's menus are drawn: over the dialog, as the scrolling form would cut them off.
pub(super) const MENUS: rune::OverlayTarget = rune::OverlayTarget::new("scheduled-task-editor-menus");

/// A `Select`: the trigger and, while open, its options as a list box.
pub(super) fn select_control<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    sel: EditorSelect,
    value: &str,
    placeholder: &str,
    options: &[Opt],
    disabled: bool,
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let open = ed.open_select == Some(sel);
    let chosen = options.iter().find(|o| o.value == value);
    let current = chosen.map_or(placeholder, |o| o.label.as_str());
    let mark = chosen.and_then(|o| o.provider.as_ref()).map(|(id, label)| provider_mark(id, label, look));
    let trigger = select_trigger_with_mark::<H>(
        mark,
        (sel.key(), sel.aria_label(), current),
        open,
        (SelectSize::Default, disabled),
        move |h| h.scheduled_editor_action(EditorAction::ToggleSelect(sel)),
        p,
        t,
    )
    .min_w(0.0)
    .grow(1.0);
    let mut control = row().key(format!("{}-control", sel.key())).w_full().min_w(0.0).child(trigger);
    if open {
        let entries: Vec<MenuEntry> = options
            .iter()
            .map(|o| {
                let mut item = MenuItem::new(&o.value, &o.label).disabled(o.disabled);
                if let Some(i) = o.icon {
                    item = item.icon(i);
                }
                MenuEntry::Option { item, checked: o.value == value }
            })
            .collect();
        // A long list (time zones) scrolls inside half the window.
        control = control.portal(
            MENUS,
            menu(
                &format!("{}-menu", sel.key()),
                sel.key(),
                &entries,
                ed.highlight,
                MenuHandlers {
                    select: Rc::new(move |h: &mut H, id: &str, _tx: &mut Tx| {
                        h.scheduled_editor_action(EditorAction::Choose(sel, id.to_owned()));
                    }),
                    highlight: Rc::new(|h: &mut H, row| h.scheduled_editor_action(EditorAction::Highlight(row))),
                    dismiss: Box::new(|h: &mut H, _tx: &mut Tx| h.scheduled_editor_action(EditorAction::CloseSelect)),
                },
                &look.m,
                p,
                t,
            )
            .max_h(look.viewport.1 * 0.5)
            .scroll(rune::ScrollSpec::default()),
        );
    }
    control
}

pub(super) fn row_field(
    key: &str,
    label: &str,
    desc: Option<&str>,
    control: El,
    layout: FieldLayout,
    look: &ScheduledLook,
) -> El {
    field(key, label, desc, control, layout, Chrome::Default, &look.p, &look.t)
}

pub(super) fn small(s: impl Into<String>, ink: rune::Color, look: &ScheduledLook) -> El {
    text(s.into()).font(look.t.small).color(ink).wrap()
}

/// `<Callout color="red">` around one line of small text.
pub(super) fn red_callout(body: &str, look: &ScheduledLook) -> El {
    let ink = look.p.status(Tone::Red);
    col()
        .radius(RADII.card)
        .fill(ink.surface)
        .padding(12.0)
        .child(text(body.to_owned()).font(look.t.small).color(ink.ink).wrap())
}

/// A red line under a field, inset like the rows around it.
pub(super) fn field_error(body: &str, look: &ScheduledLook) -> El {
    small(body, look.p.status(Tone::Red).ink, look).role("alert").px(16.0).pb(8.0)
}

/// A `<details>` summary inside a field set: a chevron and a quiet title.
pub(super) fn disclosure<H: ScheduledViewHost>(
    key: &str,
    title: &str,
    open: bool,
    action: fn() -> EditorAction,
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    col().key(key.to_owned()).px(16.0).py(12.0).child(
        row()
            .key(format!("{key}-summary"))
            .role("button")
            .label(title.to_owned())
            .expanded(open)
            .focusable(true)
            .items_center()
            .gap(8.0)
            .radius(RADII.control)
            .child(
                icon(if open { &aiden_icons::lucide::CHEVRON_DOWN } else { &aiden_icons::lucide::CHEVRON_RIGHT }, 16.0)
                    .color(p.text2)
                    .a11y_hidden(),
            )
            .child(text(title.to_owned()).font(t.small_strong_plain).color(p.text2))
            .on_press(move |h: &mut H| h.scheduled_editor_action(action())),
    )
}
