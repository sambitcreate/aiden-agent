//! Read-only grabbed browser element chips in user messages (`renderer/components/grabbed-element-chip.tsx`).

use aiden_markdown::MarkdownTheme;
use aiden_protocol::ChatMessage;
use aiden_shared::browser_element_grab::{
    GrabbedElementContextV1, GrabbedElementsParseMode, format_grabbed_component_hierarchy,
    format_grabbed_elements_for_prompt, format_grabbed_source_location, grabbed_element_thumbnail_id,
    parse_grabbed_elements,
};
use aiden_transcript_core::effects::TranscriptEffect;
use aiden_ui::components::button::{Button, Size, Variant};
use rune::{El, Key, Tx, col, el, icon, row, text};

use crate::host::AttachmentImage;

use crate::host::TranscriptHost;

/// Parse valid `grabbedElements` attached to a stored user message.
pub fn message_grabbed_elements(message: &ChatMessage) -> Vec<GrabbedElementContextV1> {
    let Some(raw) = message.extra.get("grabbedElements") else {
        return Vec::new();
    };
    parse_grabbed_elements(Some(raw), GrabbedElementsParseMode::Stored).ok().flatten().unwrap_or_default()
}

/// Renders the read-only `GrabbedElementChips` (`mode="transcript"`) above a user message bubble.
pub fn user_chips<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    message: &ChatMessage,
    theme: &MarkdownTheme,
) -> Option<El> {
    let elements = message_grabbed_elements(message);
    if elements.is_empty() {
        return None;
    }
    let p = &theme.pal;
    let t = &theme.ty;
    let ui = host.transcript_ui();
    let mut list = row()
        .key(format!("{key}-grabbed-elements"))
        .role("list")
        .label("Included browser elements")
        .flex_wrap()
        .justify_end()
        .gap(6.0);

    for element in elements {
        let chip_key = format!("{key}-grabbed-element-chip-{}", element.id);
        let open = ui.grabbed_chip_open.as_deref() == Some(chip_key.as_str());
        let trigger_key = format!("{chip_key}-trigger");
        let toggle_key = chip_key.clone();
        let trigger = row()
            .key(trigger_key)
            .role("button")
            .label(format!("Inspect browser element {}", element.label))
            .expanded(open)
            .focusable(true)
            .press_on_return()
            .items_center()
            .gap(6.0)
            .min_h(36.0)
            .px(10.0)
            .radius(aiden_theme::generated::RADII.control)
            .fill(if open { p.list_selection } else { p.control })
            .hover_fill(if open { p.list_selection } else { p.control_hover })
            .on_press(move |h: &mut H| {
                let cur = &mut h.transcript_ui_mut().grabbed_chip_open;
                if cur.as_deref() == Some(toggle_key.as_str()) {
                    *cur = None;
                } else {
                    *cur = Some(toggle_key.clone());
                }
            })
            .child(icon(&aiden_icons::lucide::MOUSE_POINTER_2, 14.0).color(p.accent_text).a11y_hidden())
            .child(text(element.label.clone()).font(t.code).color(p.text).truncate().max_w(192.0));

        let mut item = col().key(chip_key.clone()).role("listitem").child(trigger);
        if open {
            // Radix's Escape listener is document-wide: it closes the popover with focus still on
            // the trigger that opened it, too.
            let esc_trigger = format!("{chip_key}-trigger");
            item = item
                .on_key(move |h: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
                    if ev.key != Key::Escape {
                        return false;
                    }
                    h.transcript_ui_mut().grabbed_chip_open = None;
                    tx.focus(&esc_trigger, true);
                    true
                })
                .child(inspect_popover::<H>(host, &chip_key, &element, message, theme));
        }
        list = list.child(item);
    }

    Some(list)
}

fn inspect_popover<H: TranscriptHost + 'static>(
    host: &H,
    chip_key: &str,
    element: &GrabbedElementContextV1,
    message: &ChatMessage,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let details_open = host.transcript_ui().grabbed_chip_details_open.contains(chip_key);
    let copy_payload = format_grabbed_elements_for_prompt(std::slice::from_ref(element), false);
    let hierarchy = format_grabbed_component_hierarchy(element);

    let trigger_key = format!("{chip_key}-trigger");
    let mut card = col()
        .key(format!("{chip_key}-popover"))
        .role("dialog")
        .label("Included with message")
        // `onEscapeKeyDown={() => closePopover(true)}`: focus returns to the chip's trigger.
        .on_key(move |h: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key != Key::Escape {
                return false;
            }
            h.transcript_ui_mut().grabbed_chip_open = None;
            tx.focus(&trigger_key, true);
            true
        })
        .w(312.0)
        .mt(6.0)
        .padding(12.0)
        .gap(8.0)
        .radius(aiden_theme::generated::RADII.popover)
        .fill(p.popover)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(icon(&aiden_icons::lucide::MOUSE_POINTER_2, 14.0).color(p.accent_text).a11y_hidden())
                        .child(text("Included with message").font(t.small).color(p.text)),
                )
                .child(
                    Button::<H>::new(format!("{chip_key}-copy"), "Copy element context")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::COPY)
                        .icon_only()
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            h.transcript_effect(TranscriptEffect::CopyText(copy_payload.clone()), tx);
                        })
                        .build(p, t),
                ),
        )
        .child(
            row()
                .gap(8.0)
                .child(text("Element").font(t.small).color(p.text3).w(76.0))
                .child(text(element.label.clone()).font(t.code).color(p.text).truncate()),
        );

    if let Some(comp) = &hierarchy {
        card = card.child(
            row()
                .gap(8.0)
                .child(text("Component").font(t.small).color(p.text3).w(76.0))
                .child(text(comp.clone()).font(t.code).color(p.text2).wrap()),
        );
    } else {
        card = card.child(
            row()
                .gap(8.0)
                .child(text("Selector").font(t.small).color(p.text3).w(76.0))
                .child(text(element.selector.clone()).font(t.code).color(p.text2).wrap()),
        );
    }

    // The linked thumbnail travels as one of the message's attachments (`resolveThumbnailSource`).
    let thumb_id = element.thumbnail_attachment_id.clone().or_else(|| grabbed_element_thumbnail_id(&element.id).ok());
    let thumbnail = thumb_id.and_then(|id| message.attachments.iter().flatten().find(|a| a.id == id));
    if let Some(AttachmentImage::Ready(image)) = thumbnail.map(|a| host.attachment_image(a)) {
        // `block max-h-[136px] max-w-full rounded-xs object-contain` in a `bg-well p-1` box.
        let mut thumb = el()
            .role("image")
            .label(format!("{} preview", element.label))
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
                .items_center()
                .justify_center()
                .padding(4.0)
                .radius(aiden_theme::generated::RADII.menu)
                .fill(p.well)
                .child(thumb),
        );
    }

    let toggle_id = chip_key.to_owned();
    let toggle_label = if details_open { "Hide details" } else { "Show more details" };
    card = card.child(
        Button::<H>::new(format!("{chip_key}-details-toggle"), toggle_label)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .expanded(details_open)
            .on_press(move |h: &mut H, _tx: &mut Tx| {
                let set = &mut h.transcript_ui_mut().grabbed_chip_details_open;
                if !set.remove(&toggle_id) {
                    set.insert(toggle_id.clone());
                }
            })
            .build(p, t),
    );

    if details_open {
        let mut details = col().gap(6.0);
        if let Some(source) = &element.source {
            details = details.child(
                row()
                    .gap(8.0)
                    .child(text("Source").font(t.small).color(p.text3).w(76.0))
                    .child(text(format_grabbed_source_location(source)).font(t.code).color(p.text).wrap()),
            );
        }
        details = details.child(
            row()
                .gap(8.0)
                .child(text("Framework").font(t.small).color(p.text3).w(76.0))
                .child(text(element.framework.display_label()).font(t.mini).color(p.text2)),
        );
        if hierarchy.is_some() {
            let sel = if element.in_iframe == Some(true) {
                format!("{} (iframe)", element.selector)
            } else {
                element.selector.clone()
            };
            details = details.child(
                row()
                    .gap(8.0)
                    .child(text("Selector").font(t.small).color(p.text3).w(76.0))
                    .child(text(sel).font(t.code).color(p.text2).wrap()),
            );
        }
        let b = element.bounding_box;
        details = details.child(
            row().gap(8.0).child(text("Size").font(t.small).color(p.text3).w(76.0)).child(
                text(format!(
                    "{} × {} px at ({}, {})",
                    b.width.round() as i64,
                    b.height.round() as i64,
                    b.x.round() as i64,
                    b.y.round() as i64
                ))
                .font(t.code)
                .color(p.text2),
            ),
        );
        if !element.page_url.is_empty() {
            let page = match &element.page_title {
                Some(title) if !title.is_empty() => format!("{title} — {}", element.page_url),
                _ => element.page_url.clone(),
            };
            details = details.child(
                row()
                    .gap(8.0)
                    .child(text("Page").font(t.small).color(p.text3).w(76.0))
                    .child(text(page).font(t.mini).color(p.text2).wrap()),
            );
        }
        card = card.child(details);
    }

    card
}
