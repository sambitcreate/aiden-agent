//! Grabbed browser element chips in the composer (`renderer/components/grabbed-element-chip.tsx`,
//! `GrabbedElementChips mode="composer"`).

use aiden_icons::lucide;
use aiden_shared::browser_element_grab::{
    GrabbedElementContextV1, GrabbedPropValue, format_grabbed_component_hierarchy, format_grabbed_elements_for_prompt,
    format_grabbed_source_location, grabbed_element_thumbnail_id,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::{Pal, Type};
use rune::{Align, El, Key, Side, TextStyle, Tx, col, el, icon, row, text};

use super::shadows;
use super::shell::COMPOSER_INPUT_KEY;
use crate::{ComposerHost, ComposerState};

/// Key of the `"Selected browser elements"` list.
pub const GRABBED_CHIPS_KEY: &str = "composer-grabbed-elements";

/// A chip's key (`data-grabbed-element-chip={id}`).
pub fn grabbed_chip_key(id: &str) -> String {
    format!("grabbed-element-chip-{id}")
}

/// A chip's popover key (`data-grabbed-element-popover={id}`).
pub fn grabbed_popover_key(id: &str) -> String {
    format!("grabbed-element-popover-{id}")
}

/// `GRAB_POPOVER_OPEN_DELAY_MS`: a hover preview opens after this long.
pub const GRAB_POPOVER_OPEN_DELAY_MS: i64 = 250;
/// `GRAB_POPOVER_CLOSE_DELAY_MS`: an unpinned preview closes this long after the pointer leaves.
pub const GRAB_POPOVER_CLOSE_DELAY_MS: i64 = 140;
/// `copyTimerRef`: how long "Copied element context" shows.
const COPIED_MS: i64 = 1500;

fn trigger_key(id: &str) -> String {
    format!("grabbed-element-trigger-{id}")
}

/// The chip popover as it stands at `now` (`open`, `pinned`, `copied`), with due timers applied
/// but nothing written back.
fn popover_at(state: &ComposerState, now: i64) -> (Option<String>, bool, bool) {
    let mut open = state.grabbed_chip_open.clone();
    let mut pinned = open.is_some() && state.grabbed_chip_pinned;
    if open.is_none()
        && let Some((id, at)) = &state.grabbed_hover_open_at
        && now >= *at
    {
        open = Some(id.clone());
        pinned = false;
    }
    if state.grabbed_close_at.is_some_and(|at| now >= at) && !pinned {
        open = None;
    }
    let copied = state.grabbed_copied && !state.grabbed_copied_until.is_some_and(|at| now >= at);
    (open, pinned, copied)
}

/// Applies due timers to the state (`setTimeout` callbacks firing).
fn settle_timers(state: &mut ComposerState, now: i64) {
    let (open, pinned, copied) = popover_at(state, now);
    if state.grabbed_hover_open_at.as_ref().is_some_and(|(_, at)| now >= *at) {
        state.grabbed_hover_open_at = None;
    }
    if state.grabbed_close_at.is_some_and(|at| now >= at) {
        state.grabbed_close_at = None;
    }
    if state.grabbed_copied_until.is_some_and(|at| now >= at) {
        state.grabbed_copied_until = None;
    }
    if open != state.grabbed_chip_open {
        state.grabbed_details_open = state.grabbed_details_open && open.is_some();
    }
    state.grabbed_chip_open = open;
    state.grabbed_chip_pinned = pinned;
    state.grabbed_copied = copied;
}

fn clear_hover_timer(state: &mut ComposerState) {
    state.grabbed_hover_open_at = None;
    state.grabbed_close_at = None;
}

/// `openPopover(pin)` / `pinPopover()`.
fn open_popover(state: &mut ComposerState, id: &str, pin: bool) {
    clear_hover_timer(state);
    if state.grabbed_chip_open.as_deref() != Some(id) {
        state.grabbed_details_open = false;
        state.grabbed_chip_pinned = false;
    }
    if pin {
        state.grabbed_chip_pinned = true;
    }
    state.grabbed_chip_open = Some(id.to_owned());
}

/// `closePopover()`.
fn close_popover(state: &mut ComposerState) {
    clear_hover_timer(state);
    state.grabbed_chip_pinned = false;
    state.grabbed_chip_open = None;
}

/// `scheduleHoverClose`: an open, unpinned popover closes after the grace period.
fn schedule_hover_close(state: &mut ComposerState, now: i64, tx: &mut Tx) {
    clear_hover_timer(state);
    if state.grabbed_chip_open.is_some() && !state.grabbed_chip_pinned {
        state.grabbed_close_at = Some(now + GRAB_POPOVER_CLOSE_DELAY_MS);
        tx.wake_after(std::time::Duration::from_millis(GRAB_POPOVER_CLOSE_DELAY_MS as u64));
    }
}

fn mono(base: TextStyle, t: &Type) -> TextStyle {
    TextStyle { size: base.size, line_height: base.line_height, ..t.code }
}

fn framework_label(element: &GrabbedElementContextV1) -> &'static str {
    element.framework.display_label()
}

fn prop_text(value: &GrabbedPropValue) -> String {
    match value {
        GrabbedPropValue::String(s) => aiden_json::to_string(&aiden_json::Value::String(s.as_str().into())),
        GrabbedPropValue::Null => "null".to_owned(),
        GrabbedPropValue::Bool(b) => b.to_string(),
        GrabbedPropValue::Number(n) => aiden_json::js_number_to_string(*n),
    }
}

/// `buildDetailRows`: the rows behind "Show N more details".
fn detail_rows(element: &GrabbedElementContextV1, has_hierarchy: bool, p: &Pal, t: &Type) -> Vec<(&'static str, El)> {
    let mut rows: Vec<(&'static str, El)> = Vec::new();
    if let Some(source) = &element.source {
        rows.push(("Source", text(format_grabbed_source_location(source)).font(mono(t.mini, t)).color(p.text).wrap()));
    }
    rows.push(("Framework", badge(framework_label(element), BadgeColor::Gray, true, p, t)));
    if has_hierarchy {
        let selector = if element.in_iframe == Some(true) {
            format!("{} (iframe)", element.selector)
        } else {
            element.selector.clone()
        };
        rows.push(("Selector", text(selector).font(mono(t.mini, t)).color(p.text2).wrap()));
    }
    let b = element.bounding_box;
    rows.push((
        "Size",
        text(format!(
            "{} × {} px at ({}, {})",
            b.width.round() as i64,
            b.height.round() as i64,
            b.x.round() as i64,
            b.y.round() as i64
        ))
        .font(mono(t.mini, t))
        .color(p.text2),
    ));
    if !element.page_url.is_empty() {
        let page = match &element.page_title {
            Some(title) if !title.is_empty() => format!("{title} — {}", element.page_url),
            _ => element.page_url.clone(),
        };
        rows.push(("Page", text(page).font(t.mini).color(p.text2).wrap()));
    }
    if let Some(props) = element.props.as_ref().filter(|m| !m.is_empty()) {
        let mut entries: Vec<_> = props.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        let line = entries.iter().map(|(k, v)| format!("{k}={}", prop_text(v))).collect::<Vec<_>>().join(", ");
        rows.push(("Props", text(line).font(mono(t.mini, t)).color(p.text2).wrap()));
    }
    if let Some(styles) = element.computed_styles.as_ref().filter(|m| !m.is_empty()) {
        let mut entries: Vec<_> = styles.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        let line = entries.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("; ");
        rows.push(("Styles", text(line).font(mono(t.mini, t)).color(p.text2).wrap()));
    }
    if !element.html_snippet.is_empty() {
        let html = &element.html_snippet;
        rows.push((
            "HTML",
            col()
                .w_full()
                .max_h(112.0)
                .scroll(rune::ScrollSpec::default())
                .padding(8.0)
                .radius(aiden_theme::generated::RADII.menu)
                .fill(p.well)
                .child(text(html.clone()).font(mono(t.mini, t)).color(p.text2).wrap()),
        ));
    }
    rows
}

fn dl_row(label: &'static str, value: El, p: &Pal, t: &Type) -> El {
    // `grid-cols-[76px_minmax(0,1fr)] gap-x-2`.
    row()
        .w_full()
        .gap(8.0)
        .child(text(label).font(t.small).color(p.text3).w(76.0))
        .child(col().min_w(0.0).grow(1.0).child(value))
}

fn popover<H: ComposerHost + 'static>(
    host: &H,
    element: &GrabbedElementContextV1,
    text_only: bool,
    pinned: bool,
    copied: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let state = host.composer();
    let chip_key = grabbed_chip_key(&element.id);
    let trigger = trigger_key(&element.id);
    let hierarchy = format_grabbed_component_hierarchy(element);
    let rows = detail_rows(element, hierarchy.is_some(), p, t);
    let copy_payload = format_grabbed_elements_for_prompt(std::slice::from_ref(element), false);
    let mut card = col()
        .key(grabbed_popover_key(&element.id))
        .role("dialog")
        .label("Included with your message")
        // `max-h-[min(70vh,520px)] w-[min(92vw,312px)] p-3 rounded-popover bg-popover`.
        .w(312.0)
        .max_h(520.0)
        .scroll(rune::ScrollSpec::default())
        .padding(12.0)
        .radius(aiden_theme::generated::RADII.popover)
        .fill(p.popover)
        .anchored_fit(chip_key.clone(), Side::Top, Align::Start, 8.0)
        // Hover previews never steal keyboard focus from the composer.
        .preserve_focus_on_press(!pinned)
        // `onPointerEnter={clearHoverTimer}` / `onPointerLeave={scheduleHoverClose}`.
        .on_hover_change(|h: &mut H, inside: bool, tx: &mut Tx| {
            let now = h.now_ms();
            let st = h.composer_mut();
            settle_timers(st, now);
            if inside {
                clear_hover_timer(st);
            } else {
                schedule_hover_close(st, now, tx);
            }
        })
        // `onEscapeKeyDown={() => closePopover(true)}`: focus returns to the chip's trigger.
        .on_key(move |h: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key != Key::Escape {
                return false;
            }
            close_popover(h.composer_mut());
            tx.focus(&trigger, true);
            true
        })
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .min_w(0.0)
                        .items_center()
                        .gap(6.0)
                        .child(icon(&lucide::MOUSE_POINTER_2, 14.0).color(p.accent_text).a11y_hidden())
                        .child(text("Included with your message").font(t.small_strong).color(p.text).truncate()),
                )
                .child(
                    Button::<H>::new(
                        format!("{chip_key}-copy"),
                        if copied { "Copied element context" } else { "Copy element context" },
                    )
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(if copied { &lucide::CHECK } else { &lucide::COPY })
                    .icon_only()
                    .on_press(move |h: &mut H, tx: &mut Tx| {
                        // `handleCopyContext`: pin, copy, then "Copied" for 1.5 s.
                        let now = h.now_ms();
                        let st = h.composer_mut();
                        settle_timers(st, now);
                        let id = st.grabbed_chip_open.clone().unwrap_or_default();
                        open_popover(st, &id, true);
                        tx.copy(copy_payload.clone());
                        st.grabbed_copied = true;
                        st.grabbed_copied_until = Some(now + COPIED_MS);
                        tx.wake_after(std::time::Duration::from_millis(COPIED_MS as u64));
                    })
                    .build(p, t),
                ),
        );
    let thumb_id = element.thumbnail_attachment_id.clone().or_else(|| grabbed_element_thumbnail_id(&element.id).ok());
    if let Some(attachment) = thumb_id.and_then(|id| state.attachments.iter().find(|a| a.id == id))
        && let Some(image) = host.attachment_thumbnail(attachment)
    {
        // `block max-h-[136px] max-w-full object-contain`: the bitmap has no intrinsic layout
        // size in Rune, so the contained size is computed from its pixels (the well's content
        // box is the 288px card minus its 4px padding).
        let mut thumb = el()
            .role("image")
            .label(format!("{} preview", element.label))
            .max_h(136.0)
            .max_w(280.0)
            .radius(aiden_theme::generated::RADII.xs)
            .pixels(image.pixels());
        if let Some([w, h]) = image.size() {
            let (w, h) = ((w as f32).max(1.0), (h as f32).max(1.0));
            let scale = (136.0 / h).min(280.0 / w).min(1.0);
            thumb = thumb.size(w * scale, h * scale);
        }
        card = card.child(
            row()
                .w_full()
                .mt(10.0)
                .items_center()
                .justify_center()
                .padding(4.0)
                .radius(aiden_theme::generated::RADII.menu)
                .fill(p.well)
                .child(thumb),
        );
    }
    if text_only {
        card = card.child(
            text("Text context only for this model")
                .font(t.mini)
                .color(p.text2)
                .mt(8.0)
                .px(8.0)
                .py(4.0)
                .radius(aiden_theme::generated::RADII.menu)
                .fill(p.well),
        );
    }
    let mut summary = col().w_full().mt(10.0).gap(6.0).child(dl_row(
        "Element",
        text(element.label.clone()).font(mono(t.small, t)).color(p.text).truncate(),
        p,
        t,
    ));
    summary = match &hierarchy {
        Some(component) => summary.child(dl_row(
            "Component",
            text(component.clone()).font(mono(t.small, t)).color(p.text2).wrap(),
            p,
            t,
        )),
        None => summary.child(dl_row(
            "Selector",
            text(element.selector.clone()).font(mono(t.small, t)).color(p.text2).wrap(),
            p,
            t,
        )),
    };
    card = card.child(summary);
    if !rows.is_empty() {
        let open = state.grabbed_details_open;
        let count = rows.len();
        let label = if open {
            "Hide details".to_owned()
        } else {
            format!("Show {count} more {}", if count == 1 { "detail" } else { "details" })
        };
        let mut details = col().w_full().mt(10.0).pt(8.0).border_sides([1.0, 0.0, 0.0, 0.0], p.separator).child(
            row()
                .key(format!("{chip_key}-details-toggle"))
                .role("button")
                .label(label.clone())
                .expanded(open)
                .focusable(true)
                .press_on_return()
                .w_full()
                .items_center()
                .gap(4.0)
                .px(4.0)
                .py(4.0)
                .radius(aiden_theme::generated::RADII.menu)
                .hover_fill(p.list_hover)
                .on_press(|h: &mut H| {
                    let now = h.now_ms();
                    let st = h.composer_mut();
                    settle_timers(st, now);
                    let next = !st.grabbed_details_open;
                    if next {
                        let id = st.grabbed_chip_open.clone().unwrap_or_default();
                        open_popover(st, &id, true);
                    }
                    st.grabbed_details_open = next;
                })
                .child(
                    icon(if open { &lucide::CHEVRON_DOWN } else { &lucide::CHEVRON_RIGHT }, 14.0)
                        .color(p.text3)
                        .a11y_hidden(),
                )
                .child(text(label).font(t.small).color(p.text2)),
        );
        if open {
            let mut list = col().w_full().mt(8.0).gap(8.0);
            for (label, value) in rows {
                list = list.child(dl_row(label, value, p, t));
            }
            details = details.child(list);
        }
        card = card.child(details);
    }
    shadows(card, p.elevation.popover)
}

/// `GrabbedElementChips mode="composer"`: one chip per staged element (inspect + remove), and the
/// text-only hint under them. `None` when nothing is staged.
pub fn grabbed_chips<H: ComposerHost + 'static>(host: &H, p: &Pal, t: &Type) -> Option<El> {
    let state = host.composer();
    if state.grabbed_elements.is_empty() {
        return None;
    }
    let disabled = state.sending;
    let text_only = host.snapshot().text_only_model;
    let (open_id, pinned_open, copied) = popover_at(state, host.now_ms());
    let mut list = row().key(GRABBED_CHIPS_KEY).role("list").label("Selected browser elements").flex_wrap().gap(6.0);
    let mut overlay = None;
    for element in &state.grabbed_elements {
        let id = element.id.clone();
        let open = open_id.as_deref() == Some(id.as_str());
        let pinned = open && pinned_open;
        let (toggle_id, hover_id, remove_id) = (id.clone(), id.clone(), id.clone());
        let trigger = row()
            .key(trigger_key(&id))
            .role("button")
            .label(format!("Inspect browser element {}", element.label))
            .expanded(open)
            .focusable(true)
            .press_on_return()
            .items_center()
            .gap(6.0)
            .min_h(36.0)
            .min_w(0.0)
            .pl(10.0)
            .pr(6.0)
            .radius(aiden_theme::generated::RADII.control)
            // `onPointerEnter={scheduleHoverOpen}` / `onPointerLeave={scheduleHoverClose}`.
            .on_hover_change(move |h: &mut H, inside: bool, tx: &mut Tx| {
                let now = h.now_ms();
                let st = h.composer_mut();
                settle_timers(st, now);
                if inside {
                    clear_hover_timer(st);
                    if st.grabbed_chip_open.as_deref() != Some(hover_id.as_str()) {
                        st.grabbed_hover_open_at = Some((hover_id.clone(), now + GRAB_POPOVER_OPEN_DELAY_MS));
                        tx.wake_after(std::time::Duration::from_millis(GRAB_POPOVER_OPEN_DELAY_MS as u64));
                    }
                } else {
                    schedule_hover_close(st, now, tx);
                }
            })
            // `togglePin`.
            .on_press(move |h: &mut H| {
                let now = h.now_ms();
                let st = h.composer_mut();
                settle_timers(st, now);
                if st.grabbed_chip_open.as_deref() == Some(toggle_id.as_str()) && st.grabbed_chip_pinned {
                    close_popover(st);
                } else {
                    open_popover(st, &toggle_id, true);
                }
            })
            .child(icon(&lucide::MOUSE_POINTER_2, 14.0).color(p.accent_text).a11y_hidden())
            .child(text(element.label.clone()).font(mono(t.small, t)).color(p.text).truncate().max_w(192.0));
        let remove = row()
            .key(format!("grabbed-element-remove-{id}"))
            .role("button")
            .label(format!("Remove {}", element.label))
            .focusable(!disabled)
            .aria_disabled(disabled)
            .w(32.0)
            .h(32.0)
            .items_center()
            .justify_center()
            .radius(aiden_theme::generated::RADII.control)
            .hover_fill(p.list_hover)
            .press_fill(p.list_selection)
            .opacity(if disabled { 0.45 } else { 1.0 })
            .child(icon(&lucide::X, 14.0).color(p.text3).a11y_hidden())
            .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                if h.composer().sending {
                    return;
                }
                crate::grab::remove_grabbed_element(h.composer_mut(), &remove_id);
                tx.focus(COMPOSER_INPUT_KEY, false);
            });
        list = list.child(
            row()
                .key(grabbed_chip_key(&id))
                .role("listitem")
                .items_center()
                .min_h(36.0)
                .min_w(0.0)
                .pr(2.0)
                .radius(aiden_theme::generated::RADII.control)
                .fill(if pinned { p.list_selection } else { p.control })
                .hover_fill(if pinned { p.list_selection } else { p.control_hover })
                .child(trigger)
                .child(remove),
        );
        if open {
            overlay = Some(popover(host, element, text_only, pinned, copied, p, t));
        }
    }
    // `mb-1.5 px-1.5`.
    let mut out = col().w_full().px(6.0).mb(6.0).child(list);
    if text_only {
        out = out.child(text("Text context only for this model").font(t.mini).color(p.text3).mt(4.0).px(2.0));
    }
    if let Some(overlay) = overlay {
        out = out.child(overlay);
    }
    Some(out)
}
