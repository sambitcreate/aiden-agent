//! `ContextMeter` (`context-meter.tsx`): the footer's pips and percent, and its details.

use aiden_composer_core::context_pressure::{
    ChatContextPressure, ContextPressureSource, context_pressure_percent, format_context_token_count,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{PopupMotion, popup_motion};
use aiden_ui::{Motion, Pal, ShapeExt, Type};
use rune::{Align, El, Side, Tx, col, el, row, text};

use super::context_breakdown::{context_pips_lit, context_status, context_tiles_view};
use super::shadows;

use crate::ComposerHost;
use crate::format::{ContextMeterPhase, context_meter_phase, context_percent_label, context_state_text};

/// The trigger's key.
pub const METER_KEY: &str = "context-meter";

fn token_label(pressure: &ChatContextPressure, value: f64) -> String {
    let prefix = if pressure.source == ContextPressureSource::Estimated { "~" } else { "" };
    format!("{prefix}{}", format_context_token_count(value))
}

/// `ContextPips`: ten pips, one per tenth of the usable input.
pub fn context_pips(percent: f64, warning: bool, used: bool, p: &Pal) -> El {
    let lit = context_pips_lit(percent, used);
    let on = if warning { p.support[2].fill } else { p.fill_accent.rest };
    let pip = |index| el().w(3.0).h(10.0).circle().fill(if index < lit { on } else { p.control_active });
    row().gap(2.0).items_center().a11y_hidden().children((0..10).map(pip))
}

/// The meter: nothing until main supplies a projection.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn context_meter<H: ComposerHost + 'static>(
    pressure: Option<&ChatContextPressure>,
    compacting: bool,
    recently_compacted: bool,
    open: bool,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    context_meter_with_options::<H>(pressure, compacting, recently_compacted, open, false, false, None, m, p, t)
}

/// The meter with progressive disclosure (`quietWhenHealthy`): stays hidden while pressure is
/// healthy (`Normal`, <80%) and closed (used in Chat bubbles / `Cards` mode).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props plus responsive compact toggle")]
pub fn context_meter_with_options<H: ComposerHost + 'static>(
    pressure: Option<&ChatContextPressure>,
    compacting: bool,
    recently_compacted: bool,
    open: bool,
    compact: bool,
    quiet_when_healthy: bool,
    on_view_details: Option<fn(&mut H, &mut Tx)>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(pressure) = pressure else { return el() };
    let percent = context_pressure_percent(pressure.percent_of_usable_input);
    let phase = context_meter_phase(pressure, compacting, recently_compacted);
    if quiet_when_healthy && phase == ContextMeterPhase::Normal && !open {
        return el();
    }
    let emphasized = matches!(phase, ContextMeterPhase::CompactionPending | ContextMeterPhase::Compacting);
    let warning = emphasized || phase == ContextMeterPhase::Approaching;
    let ink = if emphasized { p.support[2].fill } else { p.text2 };
    let label = format!(
        "Context usage, {percent} percent{}",
        if emphasized { ", will compact before the next request" } else { "" }
    );
    let pips = context_pips(percent, warning, pressure.context_tokens > 0.0, p);
    let mut inner = row().items_center().gap(4.0).child(pips);
    if !compact {
        inner = inner.child(
            text(context_percent_label(percent, pressure.context_tokens))
                .key("context-meter-percent")
                .font(t.mini)
                .color(ink),
        );
    }
    let trigger = Button::<H>::new(METER_KEY, label.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .expanded(open)
        .on_press(|h: &mut H, _| {
            let s = h.composer_mut();
            s.meter_open = !s.meter_open;
        })
        // The pips and percent are the visible content; `label` stays the accessible name only.
        .content(inner)
        .build(p, t)
        .help("Projected context for the next request");
    let mut out = row().child(trigger);
    if open {
        let content = shadows(
            col()
                .key("context-meter-details")
                .role("dialog")
                .label("Context usage")
                .radius(aiden_theme::generated::RADII.popover)
                .fill(p.popover)
                .padding(14.0)
                .anchored(METER_KEY.to_owned(), Side::Top, Align::End, 6.0)
                .modal_tx(true, |h: &mut H, _tx: &mut Tx| h.composer_mut().meter_open = false)
                .child(details(pressure, percent, warning, context_state_text(pressure, phase), p, t))
                .children(on_view_details.map(|view| {
                    Button::<H>::new("context-view-details", "View context details")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            h.composer_mut().meter_open = false;
                            view(h, tx);
                        })
                        .build(p, t)
                        .mt(12.0)
                        .w_full()
                })),
            p.elevation.popover,
        );
        out = out.child(popup_motion(content, PopupMotion::Popover(Side::Top), m));
    }
    out
}

/// `ContextMeterDetails`: the window's tiles beside the headline percent, "~X of Y usable" and the
/// terms with their values, then what that means.
pub fn details(pressure: &ChatContextPressure, percent: f64, emphasized: bool, state: &str, p: &Pal, t: &Type) -> El {
    let mut rows: Vec<(&str, String)> = vec![
        ("conversation", format!("~{}", format_context_token_count(pressure.message_tokens))),
        ("system + tools", format!("~{}", format_context_token_count(pressure.static_tokens))),
    ];
    if let Some(recent) = pressure.added_after_usage_anchor_tokens {
        rows.push(("recent work", format!("~{}", format_context_token_count(recent))));
    }
    rows.push(("reserved", format!("~{}", format_context_token_count(pressure.reserved_tokens))));
    rows.push(("model context", format_context_token_count(pressure.context_window)));
    let mut list = col().key("context-meter-terms").role("list").w_full().gap(4.0).mt(10.0);
    for (term, value) in rows {
        list = list.child(
            row()
                .key(format!("context-term-{term}"))
                .role("listitem")
                .label(format!("{term}: {value}"))
                .w_full()
                .justify_between()
                .gap(12.0)
                .child(text(term).role("term").font(t.small).color(p.text3).nowrap())
                .child(text(value).role("definition").font(t.small).color(p.text2)),
        );
    }
    let ink = if emphasized { p.support[2].fill } else { p.text };
    // `w-20`: ten tiles a side.
    let tiles = col()
        .w(80.0)
        .gap(4.0)
        .child(context_tiles_view(pressure, 10, p))
        .child(text("1% per tile").font(t.mini).color(p.text3));
    let figures = col()
        .w(0.0)
        .grow(1.0)
        .min_w(0.0)
        .child(text(context_percent_label(percent, pressure.context_tokens)).font(t.heading1).color(ink))
        .child(
            text(format!(
                "{} of {} usable",
                token_label(pressure, pressure.context_tokens),
                format_context_token_count(pressure.input_budget_tokens)
            ))
            .font(t.small)
            .color(p.text2)
            .mt(2.0),
        )
        .child(list);
    col()
        .key("context-meter-body")
        // `w-[max(18rem,calc(var(--ui-font-size)*22))]`, less the popover's own padding.
        .w((t.regular.size * 22.0).max(288.0) - 28.0)
        .child(row().w_full().items_start().gap(14.0).child(tiles).child(figures))
        .child(context_status("context-meter-state", state.to_owned(), emphasized, p, t).mt(12.0))
}
