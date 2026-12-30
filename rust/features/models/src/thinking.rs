//! `ThinkingControl` (renderer/components/thinking-control.tsx): the composer's reasoning-effort
//! radiogroup. At rest only the chosen level shows, in a 72×32 box; hover or keyboard focus
//! inside it raises the whole list upward on a popover surface (`group-hover/thinking`).

use aiden_theme::generated::RADII;
use aiden_ui::{FocusExt, Pal, Type};
use rune::{El, Key, Tx, col, el, text};

/// `LABELS`.
pub fn level_label(level: &str) -> &'static str {
    match level {
        "off" => "Off",
        "low" => "Low",
        "medium" => "Med",
        "high" => "High",
        "xhigh" => "XHigh",
        "max" => "Max",
        "minimal" => "Minimal",
        _ => "",
    }
}

/// The control's hover and focus-within state (CSS `group-hover`/`group-focus-within`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThinkingUi {
    pub hovered: bool,
    pub focus_within: bool,
}

impl ThinkingUi {
    /// The list is raised.
    pub fn expanded(&self) -> bool {
        self.hovered || self.focus_within
    }
}

/// `ThinkingControl`'s props.
pub struct ThinkingProps<'a, S> {
    pub key: &'a str,
    pub level: &'a str,
    pub levels: &'a [&'static str],
    /// `canDisable` (default true): false names "off" "Hide" (the model keeps its minimum).
    pub can_disable: bool,
    pub disabled: bool,
    pub disabled_reason: Option<&'a str>,
    /// `providerLabel` (default "Gemini").
    pub provider_label: &'a str,
    pub on_change: fn(&mut S, &'static str),
    pub ui: fn(&mut S) -> &mut ThinkingUi,
}

/// One radio's accessible name and title.
pub fn radio_names(
    value: &str,
    can_disable: bool,
    provider_label: &str,
    reason: Option<&str>,
) -> (String, String, &'static str) {
    let hides_minimum = value == "off" && !can_disable;
    let label = if hides_minimum { "Hide" } else { level_label(value) };
    let aria = if hides_minimum {
        "Thinking: hide model thoughts".to_owned()
    } else if value == "off" {
        "Thinking: off".to_owned()
    } else {
        format!("Thinking: {value} effort")
    };
    let mut title = if hides_minimum {
        "Hide model thoughts (this model still uses its minimum thinking level)".to_owned()
    } else {
        format!("{provider_label} thinking: {value}")
    };
    if let Some(r) = reason {
        title.push_str(&format!(" · {r}"));
    }
    (aria, title, label)
}

/// The index a key moves to (`ArrowRight`/`Down` next, `Left`/`Up` previous, wrapping; `Home`,
/// `End`).
pub fn key_target(key: &Key, index: usize, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match key {
        Key::Right | Key::Down => Some((index + 1) % count),
        Key::Left | Key::Up => Some((index + count - 1) % count),
        Key::Home => Some(0),
        Key::End => Some(count - 1),
        _ => None,
    }
}

/// The radio's element key.
pub fn radio_key(key: &str, value: &str) -> String {
    format!("{key}-{value}")
}

/// The view.
pub fn thinking_control<S: 'static>(props: ThinkingProps<'_, S>, ui: &ThinkingUi, p: &Pal, t: &Type) -> El {
    let ThinkingProps {
        key,
        level,
        levels,
        can_disable,
        disabled,
        disabled_reason,
        provider_label,
        on_change,
        ui: access,
    } = props;
    let reason = if disabled { disabled_reason } else { None };
    let expanded = ui.expanded();
    let levels_owned: Vec<&'static str> = levels.to_vec();
    let mut group = col()
        .key(format!("{key}-group"))
        .role("radiogroup")
        .label(format!("{provider_label} thinking level"))
        .aria_disabled(disabled)
        .pin(None, None, Some(0.0), Some(0.0))
        .min_w(72.0)
        .items_stretch()
        .radius(RADII.dialog)
        .padding(2.0)
        .fill(if expanded { p.popover } else { aiden_ui::pal::CLEAR })
        .on_hover_change(move |s: &mut S, on, _| access(s).hovered = on)
        .on_focus_within_change(move |s: &mut S, on, _| access(s).focus_within = on);
    if expanded {
        for shadow in Pal::shadows(p.elevation.popover) {
            group = group.box_shadow(shadow);
        }
    }
    if let Some(r) = reason {
        group = group.description(r.to_owned());
    }
    for (index, &value) in levels.iter().enumerate() {
        let selected = value == level;
        let (aria, title, label) = radio_names(value, can_disable, provider_label, reason);
        let shown = selected || expanded;
        let mut radio = col()
            .key(radio_key(key, value))
            .role("radio")
            .label(aria)
            .checked(selected)
            .aria_disabled(disabled)
            .focusable(true)
            .tab_index(if selected { 0 } else { -1 })
            .help(title)
            .items_center()
            .justify_center()
            .px(12.0)
            .radius(RADII.pill)
            .focus_inset(p)
            .child(text(label).font(t.regular).color(if selected { p.text } else { p.text3 }).nowrap());
        // `min-h-7 max-h-7` when shown, `min-h-0 max-h-0` when collapsed (`#1128` fix): hidden
        // levels collapse to 0 px at rest so they never sit invisibly over the transcript.
        if shown {
            radio = radio.min_h(28.0).max_h(28.0);
        } else {
            radio = radio.min_h(0.0).max_h(0.0).h(0.0).clip_x().opacity(0.0);
        }
        if selected && expanded {
            radio = radio.fill(p.popover);
            for shadow in Pal::shadows(p.elevation.control) {
                radio = radio.box_shadow(shadow);
            }
        } else if !selected && shown {
            radio = radio.hover_fill(p.list_hover).press_fill(p.list_selection).focus_fill(p.list_selection);
        }
        if !disabled {
            // A hidden level is `pointer-events-none` until the group is hovered or focused.
            if !selected && shown {
                radio = radio.on_press(move |s: &mut S| on_change(s, value));
            }
            let (levels, base) = (levels_owned.clone(), key.to_owned());
            let current = level.to_owned();
            radio = radio.on_key(move |s: &mut S, ev, tx: &mut Tx| {
                let Some(next) = key_target(&ev.key, index, levels.len()) else { return false };
                let next_level = levels[next];
                if next_level != current {
                    on_change(s, next_level);
                }
                tx.focus(radio_key(&base, next_level), true);
                true
            });
        }
        group = group.child(radio);
    }
    el().key(key.to_owned()).w(72.0).h(32.0).child(group)
}

/// `ReasoningVisibilityControl` (renderer/components/reasoning-visibility-control.tsx): the
/// composer's switch for a local model's reasoning, shown where a local stop or model has no
/// effort levels. It changes presentation only.
pub fn reasoning_visibility_control<S: 'static>(
    key: &str,
    visible: bool,
    disabled: bool,
    on_change: fn(&mut S, bool),
    p: &Pal,
    t: &Type,
) -> El {
    let label = if visible { "Hide local model reasoning" } else { "Show local model reasoning" };
    let ink = if visible { p.text2 } else { p.text3 };
    let glyph = if visible { &aiden_icons::lucide::EYE } else { &aiden_icons::lucide::EYE_OFF };
    let mut switch = rune::row()
        .key(key.to_owned())
        .role("switch")
        .label(label)
        .checked(visible)
        .help(format!("{label}. This changes presentation only; the model's reasoning effort is unchanged."))
        .min_h(28.0)
        .items_center()
        .gap(6.0)
        .px(8.0)
        .py(2.0)
        // `role="switch"` stays out of the shared button shape (styles.css:677), so its own
        // `rounded-button` rounds the 28 px pill fully.
        .radius(aiden_theme::generated::RADII.button)
        .fill(p.control.alpha(p.control.a * 0.5))
        .child(rune::icon(glyph, 14.0).color(ink))
        // `button { font: inherit }` (styles.css:672) outranks the control's `text-small`.
        .child(text("Reasoning").font(t.button).color(ink).nowrap());
    if disabled {
        switch = switch.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
    } else {
        switch = switch
            .focusable(true)
            .hover_fill(p.list_hover)
            .focus_fill(p.list_selection)
            .on_press(move |s: &mut S| on_change(s, !visible));
    }
    switch
}
