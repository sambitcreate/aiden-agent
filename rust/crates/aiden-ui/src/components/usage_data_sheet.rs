//! The shared "What's sent" (`UsageDataSheet` in `renderer/components/usage-data.tsx`) modal
//! dialog over the live analytics registry. Used by both onboarding (`DialogLayer::Onboarding`)
//! and Settings → About (`DialogLayer::Modal`).

use aiden_theme::generated::RADII;
use rune::{El, ScrollSpec, Tx, col, el, row, text};
use serde_json::Value;

use crate::components::overlay::{
    DialogActions, DialogLayer, DialogSize, DialogState, PopupMotion, dialog_footer, popup_motion,
};
use crate::motion::Motion;
use crate::pal::{CLEAR, Pal, to_shadow};
use crate::typo::Type;

/// Props for [`usage_data_sheet`].
#[derive(Clone, Copy, Debug)]
pub struct UsageDataSheetProps<'a> {
    /// Element key for the dialog card; the footer Close button is `{dialog_key}-cancel`.
    pub dialog_key: &'a str,
    /// Element key of the trigger button that opened the sheet (for focus return).
    pub opener_key: &'a str,
    /// Modal layer (`DialogLayer::Onboarding` over setup, `DialogLayer::Modal` over Settings).
    pub layer: DialogLayer,
    /// Current window viewport `(width, height)`.
    pub viewport: (f32, f32),
}

/// `describeProperty` in `renderer/components/usage-data.tsx`.
fn describe_analytics_property(prop: &Value) -> String {
    let kind = prop.get("kind").and_then(Value::as_str).unwrap_or("");
    let values = prop
        .get("values")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    let value = if kind == "enum" && !values.is_empty() {
        format!("one of {}", values.join(", "))
    } else if kind == "boolean" {
        "yes or no".to_owned()
    } else if kind == "integer" {
        "a number".to_owned()
    } else if kind == "version" {
        "a version number".to_owned()
    } else {
        "an id from Aiden’s built-in lists, or “custom” for anything you added".to_owned()
    };
    if prop.get("optional").and_then(Value::as_bool).unwrap_or(false) {
        format!("{value}, when it applies")
    } else {
        value
    }
}

/// `PropertyList`: each field's name in the code face (`font-mono text-primary`), then its
/// description in `text-small text-secondary`.
fn property_list_el(props: &[Value], p: &Pal, t: &Type) -> El {
    if props.is_empty() {
        return text("Only the fields sent with every event.").font(t.small).color(p.text3);
    }
    let mut list = col().role("list").gap(2.0);
    for prop in props {
        let name = prop.get("name").and_then(Value::as_str).unwrap_or("");
        let line = format!("{name}: {}", describe_analytics_property(prop));
        let spans = vec![rune::Span::new(0, name.len()).mono().color(p.text)];
        list = list.child(rune::rich(line, spans).role("listitem").font(t.small).color(p.text2).wrap());
    }
    list
}

/// `SheetSection` + `SheetRow`s: a `rounded-card bg-well` box whose rows are `px-4 py-3`, each
/// but the last underlined by an inset (`inset-x-4`) separator hairline.
fn sheet_section(title: &str, rows: Vec<El>, p: &Pal, t: &Type) -> El {
    let mut box_el = col().radius(RADII.card).fill(p.well);
    let last = rows.len().saturating_sub(1);
    for (i, r) in rows.into_iter().enumerate() {
        box_el = box_el.child(col().px(16.0).py(12.0).child(r));
        if i < last {
            box_el = box_el.child(el().h(1.0).mx(16.0).fill(p.separator));
        }
    }
    col()
        .role("region")
        .label(title.to_owned())
        .gap(8.0)
        .child(text(title.to_owned()).role("heading").level(3).font(t.strong).color(p.text))
        .child(box_el)
}

/// An event's name: `mb-1 font-mono text-small-strong font-medium text-primary`.
fn sheet_event(name: &str, props: &[Value], p: &Pal, t: &Type) -> El {
    col()
        .gap(4.0)
        .child(text(name.to_owned()).font(rune::TextStyle { weight: 500.0, ..t.small_strong }.mono()).color(p.text))
        .child(property_list_el(props, p, t))
}

/// `UsageDataSheet`: the shared `Dialog` frame (`size="large"`, `confirmHidden`, so its only
/// action is a filled Close) over the live analytics registry.
///
/// The frame matches [`crate::components::overlay::dialog`], with a transparent full-window
/// backdrop (no scrim, matching React's `bg-transparent` overlay) that handles outside presses,
/// Escape via `modal_tx`, and optional `window_controls` mounted inside the modal scope.
pub fn usage_data_sheet<S: 'static>(
    props: UsageDataSheetProps<'_>,
    registry: &impl serde::Serialize,
    on_close: fn(&mut S, &mut Tx),
    window_controls: Option<El>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let (vw, vh) = props.viewport;
    let registry = serde_json::to_value(registry).unwrap_or(Value::Null);
    let list = |key: &str| registry.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let (super_props, exception_props, events) = (list("superProperties"), list("exceptionProperties"), list("events"));

    let mut normal_event_rows = Vec::new();
    let mut crash_event_rows = vec![
        col()
            .gap(4.0)
            .child(
                text("The error type and its stack trace inside Aiden. Only messages written by the JavaScript runtime are kept; every other message is withheld, and paths outside Aiden are removed.")
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            )
            .child(property_list_el(&exception_props, p, t)),
    ];
    for ev in &events {
        let name = ev.get("name").and_then(Value::as_str).unwrap_or("");
        let ev_props = ev.get("properties").and_then(Value::as_array).cloned().unwrap_or_default();
        let row_el = sheet_event(name, &ev_props, p, t);
        if name == "app_crashed" {
            crash_event_rows.push(row_el);
        } else {
            normal_event_rows.push(row_el);
        }
    }

    let body = col()
        .gap(20.0)
        .child(sheet_section("With every event", vec![property_list_el(&super_props, p, t)], p, t))
        .child(sheet_section("Events", normal_event_rows, p, t))
        .child(sheet_section("Crash and error reports", crash_event_rows, p, t))
        .child(
            text("Never sent: chats, prompts, replies, file names or contents, paths, API keys, or the names and URLs of custom providers.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );

    let mut state = DialogState::new();
    state.open = true;
    state.opener = Some(props.opener_key.to_owned());
    let footer = dialog_footer(
        DialogActions::<S> {
            key: props.dialog_key,
            cancel_label: None,
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(on_close),
            on_confirm: Box::new(|_: &mut S, _: &mut Tx| {}),
        },
        &state,
        p,
        t,
    );
    let title = "What’s sent";
    let mut card = col()
        .key(props.dialog_key.to_owned())
        .role("dialog")
        .label(title)
        .w(DialogSize::Large.width(vw))
        .max_h(vh * 0.85)
        .radius(RADII.dialog)
        .fill(p.popover)
        .px(24.0)
        .py(20.0)
        .child(
            text(title)
                .key(format!("{}-title", props.dialog_key))
                .role("heading")
                .level(2)
                .font(t.heading2)
                .color(p.text),
        )
        .child(
            text("Aiden can send only these events and fields, with a random install ID that isn’t tied to you. This release sends app lifecycle events, feature events and crash reports. Your IP address is discarded.")
                .font(t.regular)
                .color(p.text2)
                .mt(6.0)
                .wrap(),
        )
        .child(
            col()
                .key(format!("{}-body", props.dialog_key))
                .mt(16.0)
                .min_h(0.0)
                .shrink()
                .pl(2.0)
                .pr(2.0 + crate::components::shell::SCROLLBAR_GUTTER)
                .scroll(ScrollSpec::default())
                .child(body),
        )
        .child(row().mt(20.0).gap(8.0).justify_end().child(footer));
    for s in props.layer.elevation(p) {
        card = card.box_shadow(to_shadow(s));
    }
    let backdrop = el()
        .key(format!("{}-outside", props.dialog_key))
        .a11y_hidden()
        .absolute(0.0, 0.0)
        .size(vw, vh)
        .fill(CLEAR)
        .on_press_tx(on_close);
    let mut overlay = el()
        .key(format!("{}-overlay", props.dialog_key))
        .absolute(0.0, 0.0)
        .size(vw, vh)
        .fill(CLEAR)
        .items_center()
        .justify_center()
        .modal_tx(false, on_close)
        .child(backdrop)
        .child(card);
    if let Some(controls) = window_controls {
        overlay = overlay.child(controls);
    }
    popup_motion(overlay, PopupMotion::Dialog, m)
}
