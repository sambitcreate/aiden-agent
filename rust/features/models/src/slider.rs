//! `AgentSlider` (renderer/components/agent-slider.tsx): one horizontal track with 3 to 7 stops.
//! The thumb is the only focusable part (`role="slider"`); the arrow keys, Home and End move it
//! between stops that can run, and a click or drag picks the stop under the pointer. A stop that
//! can't run shows a hollow dot; choosing it never moves the chat but asks for a model instead.
//! When the chat matches no stop (Custom) the thumb goes hollow, rests on the home stop, and the
//! fill goes. The composer popover and Settings → Agent Slider's preview both draw it.

use std::rc::Rc;

use aiden_provider_prefs::agent_slider_view::{
    AgentSliderPosition, AgentSliderStopView, agent_slider_value_text, edge_agent_slider_stop, step_agent_slider_stop,
};
use aiden_theme::generated::RADII;
use aiden_ui::{FocusExt, Pal};
use rune::{El, Key, KeyEvent, Tx, col, el, icon, row, text};

use crate::Look;

/// The thumb's key (`role="slider"`).
pub const THUMB_KEY: &str = "agent-slider-thumb";
/// The track's key.
pub const TRACK_KEY: &str = "agent-slider-track";
/// Thumb diameter and its inset from the track's ends.
pub const THUMB: f32 = 28.0;
pub const INSET: f32 = 2.0;

/// A stop index handler.
pub type StopHandler<S> = Rc<dyn Fn(&mut S, usize, &mut Tx)>;
/// Type-to-search from the thumb: the typed text.
pub type TypeHandler<S> = Rc<dyn Fn(&mut S, &str, &mut Tx)>;

/// `AgentSliderProps`, plus where the host keeps the drag in progress and the track's width.
pub struct AgentSliderProps<S> {
    pub views: Vec<AgentSliderStopView>,
    pub position: AgentSliderPosition,
    pub home_index: usize,
    /// Custom: the chat's model in words, with its effort when known.
    pub custom_detail: String,
    pub disabled: bool,
    /// Why the slider can't move now, read with the thumb.
    pub disabled_reason: Option<String>,
    /// The stop under the pointer while a drag is in progress.
    pub drag: Option<usize>,
    pub drag_mut: fn(&mut S) -> &mut Option<usize>,
    /// The track's width: fixed in the popover, measured where the track fills its row.
    pub track_w: f32,
    /// Records the measured track width (`None`: the track is `track_w` wide).
    pub on_track_width: Option<fn(&mut S, f32)>,
    /// A stop that can run was chosen. Never called for the chat's own stop.
    pub on_select_stop: StopHandler<S>,
    /// A stop that can't run was chosen: ask for a model for it.
    pub on_unavailable_stop: StopHandler<S>,
    /// A printable key on the thumb.
    pub on_type_to_search: TypeHandler<S>,
}

fn stop_fraction(index: usize, count: usize) -> f32 {
    if count <= 1 { 0.0 } else { index as f32 / (count - 1) as f32 }
}

/// A transparent small icon-only button (`Button variant="transparent" size="small" iconOnly`).
pub(crate) fn reset_button(key: &str, label: String, p: &Pal) -> El {
    crate::popover::ghost(key.to_owned(), label.clone(), false, p).size(28.0, 28.0).px(0.0).justify_center().help(label)
}

/// `choose`: an unavailable stop asks for a model; the chat's own stop does nothing.
fn choose<S: 'static>(
    s: &mut S,
    index: usize,
    views: &[AgentSliderStopView],
    position: &AgentSliderPosition,
    props: (&StopHandler<S>, &StopHandler<S>),
    tx: &mut Tx,
) {
    let Some(view) = views.get(index) else { return };
    if !view.available {
        (props.1)(s, index, tx);
    } else if Some(index) != position.stop_index {
        (props.0)(s, index, tx);
    }
}

/// The slider: heading and detail over the track, with Reset to home.
pub fn agent_slider<S: 'static>(props: AgentSliderProps<S>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let AgentSliderProps {
        views,
        position,
        home_index: home,
        custom_detail: custom,
        disabled: busy,
        disabled_reason,
        drag,
        drag_mut,
        track_w,
        on_track_width,
        on_select_stop,
        on_unavailable_stop,
        on_type_to_search,
    } = props;
    let count = views.len();
    let display_pos = if let Some(idx) = drag.filter(|&i| i < count) {
        AgentSliderPosition { stop_index: Some(idx), thumb_index: idx, custom: false }
    } else {
        position
    };
    let shown = if display_pos.custom { None } else { display_pos.stop_index.and_then(|i| views.get(i)) };
    let heading = shown.map_or_else(|| "Custom".to_owned(), |v| v.label.clone());
    let detail = match shown {
        Some(v) if v.available => [v.model_label.clone(), v.effort_label.clone()]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · "),
        Some(v) => v.reason_text.clone().unwrap_or_default(),
        None => custom.clone(),
    };
    let home_view = views.get(home);
    let reset_label = format!("Reset to {}", home_view.map_or("the home stop", |v| v.label.as_str()));
    let reset_disabled =
        busy || !home_view.is_some_and(|v| v.available) || (!position.custom && position.stop_index == Some(home));
    let mut reset = reset_button("agent-slider-reset", reset_label, p);
    reset = reset.child(icon(&aiden_icons::lucide::ROTATE_CCW, 16.0).color(p.text));
    reset = if reset_disabled {
        reset.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true)
    } else {
        let select = on_select_stop.clone();
        reset.on_press(move |s: &mut S, tx: &mut Tx| select(s, home, tx))
    };
    let header = row()
        .items_center()
        .gap(4.0)
        .child(el().w(28.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .a11y_hidden()
                .child(text(heading).font(t.large_strong).color(p.text).truncate())
                .child(text(detail).font(t.small).color(p.text2).truncate()),
        )
        .child(reset);
    let fraction = stop_fraction(display_pos.thumb_index, count);
    let usable = (track_w - THUMB - INSET * 2.0).max(0.0);
    let views = Rc::new(views);
    let handle_drag = {
        let views = views.clone();
        let select = on_select_stop.clone();
        let unavailable = on_unavailable_stop.clone();
        Rc::new(move |s: &mut S, d: &mut rune::Drag, tx: &mut Tx, offset_x: f32, down_stop: Option<usize>| {
            if busy {
                return;
            }
            let stop_at_x = |track_x: f32| -> usize {
                if count <= 1 || usable <= 0.0 {
                    return 0;
                }
                let t = ((track_x - (INSET + THUMB / 2.0)) / usable).clamp(0.0, 1.0);
                (t * (count - 1) as f32).round() as usize
            };
            match d.phase {
                rune::Phase::Down => {
                    tx.focus(THUMB_KEY, false);
                    let idx = down_stop.unwrap_or_else(|| stop_at_x(offset_x + d.x));
                    *drag_mut(s) = Some(idx);
                }
                rune::Phase::Move => {
                    if drag_mut(s).is_some() {
                        let idx = stop_at_x(offset_x + d.x);
                        let target = if views.get(idx).is_some_and(|v| v.available) {
                            idx
                        } else {
                            views
                                .iter()
                                .enumerate()
                                .filter(|(_, v)| v.available)
                                .min_by_key(|(i, _)| i.abs_diff(idx))
                                .map(|(i, _)| i)
                                .unwrap_or(idx)
                        };
                        *drag_mut(s) = Some(target);
                    }
                }
                rune::Phase::Up => {
                    if let Some(idx) = drag_mut(s).take()
                        && !d.cancelled()
                    {
                        choose(s, idx, &views, &position, (&select, &unavailable), tx);
                    }
                }
            }
        })
    };
    let mut track = el().key(TRACK_KEY).mx(4.0).mt(12.0).h(32.0).radius(RADII.pill).fill(p.control);
    track = match on_track_width {
        Some(record) => track.grow(1.0).min_w(0.0).on_layout(move |s: &mut S, rect: [f32; 4]| record(s, rect[2])),
        None => track.w(track_w),
    };
    track = if busy {
        track.opacity(aiden_ui::components::DISABLED_OPACITY)
    } else {
        let handle = handle_drag.clone();
        track.hover_fill(p.control_hover).on_drag(move |s: &mut S, d: &mut rune::Drag, tx: &mut Tx| {
            handle(s, d, tx, 0.0, None);
        })
    };
    if !display_pos.custom {
        track = track.child(
            el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                .w(THUMB + INSET * 2.0 + usable * fraction)
                .radius(RADII.pill)
                .fill(p.fill_accent.rest),
        );
    }
    for (index, view) in views.iter().enumerate() {
        let lit = !display_pos.custom && view.available && index <= display_pos.thumb_index;
        let centre = INSET + THUMB / 2.0 + usable * stop_fraction(index, count);
        let size = if view.available { 6.0 } else { 8.0 };
        let mut dot = el()
            .pin(Some(centre - size / 2.0), Some(16.0 - size / 2.0), None, None)
            .size(size, size)
            .radius(RADII.pill);
        dot = if !view.available {
            dot.border(1.5, p.text4)
        } else if lit {
            dot.fill(p.fill_accent.foreground.alpha(p.fill_accent.foreground.a * 0.6))
        } else {
            dot.fill(p.text4.alpha(p.text4.a * 0.5))
        };
        track = track.child(dot);
        let half = if count > 1 { usable / (count - 1) as f32 / 2.0 } else { track_w / 2.0 };
        let left = (centre - half).max(0.0);
        let width = ((centre + half).min(track_w) - left).max(0.0);
        // `aria-hidden` click targets: the thumb is the slider's only accessible part.
        let mut target = el()
            .key(format!("agent-slider-stop-{index}"))
            .pin(Some(left), Some(0.0), None, Some(0.0))
            .w(width)
            .a11y_hidden();
        if !view.available {
            target = target.help(format!("{}: {}", view.label, view.reason_text.clone().unwrap_or_default()));
        }
        let handle = handle_drag.clone();
        track = track.child(target.on_drag(move |s: &mut S, d: &mut rune::Drag, tx: &mut Tx| {
            handle(s, d, tx, left, Some(index));
        }));
    }
    let value_text = agent_slider_value_text(&views, &display_pos, &custom);
    let thumb_left = INSET + usable * fraction;
    let keys = {
        let views = views.clone();
        let select = on_select_stop.clone();
        let search = on_type_to_search.clone();
        move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| -> bool {
            let target = match &ev.key {
                Key::Right | Key::Up | Key::PageUp => step_agent_slider_stop(&views, &position, 1),
                Key::Left | Key::Down | Key::PageDown => step_agent_slider_stop(&views, &position, -1),
                Key::Home => edge_agent_slider_stop(&views, true),
                Key::End => edge_agent_slider_stop(&views, false),
                Key::Text(c)
                    if c.chars().count() == 1
                        && !c.trim().is_empty()
                        && !ev.mods.cmd
                        && !ev.mods.ctrl
                        && !ev.mods.alt =>
                {
                    search(s, c, tx);
                    return true;
                }
                _ => return false,
            };
            if busy {
                return true;
            }
            if let Some(t) = target.filter(|t| Some(*t) != position.stop_index) {
                select(s, t, tx);
            }
            true
        }
    };
    let mut thumb = el()
        .key(THUMB_KEY)
        .role("slider")
        .label("Agent Slider")
        .orientation(rune::Orientation::Horizontal)
        .range_value((display_pos.thumb_index + 1) as f64, 1.0, count as f64)
        .a11y_value(value_text)
        .aria_disabled(busy)
        .focusable(true)
        .pin(Some(thumb_left), Some(INSET), None, None)
        .size(THUMB, THUMB)
        .radius(RADII.pill)
        .focus_default(p)
        .on_key(keys);
    if !busy {
        let thumb_idx = display_pos.thumb_index;
        let handle = handle_drag.clone();
        thumb = thumb.on_drag(move |s: &mut S, d: &mut rune::Drag, tx: &mut Tx| {
            handle(s, d, tx, thumb_left, Some(thumb_idx));
        });
    }
    thumb = if display_pos.custom {
        thumb.border(2.0, p.text4)
    } else {
        let mut th = thumb.fill(p.fill_accent.foreground);
        for sh in Pal::shadows(p.elevation.control) {
            th = th.box_shadow(sh);
        }
        th
    };
    if busy && let Some(reason) = disabled_reason {
        thumb = thumb.description(reason);
    }
    let track_row =
        if on_track_width.is_some() { row().w_full().child(track.child(thumb)) } else { track.child(thumb) };
    col().px(6.0).pt(4.0).child(header).child(track_row)
}
