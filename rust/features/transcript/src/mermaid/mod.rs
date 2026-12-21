//! Native GPU vector Mermaid diagram spring-zoom lightbox for the transcript.
//!
//! Renders local Mermaid source strings directly through `rune_kit::mermaid::try_drawing` (zero
//! network) inside `rune_kit::Preview` + `rune_kit::ImageZoom` (critically damped 0.3 s spring
//! zoom/pan, keyboard `⌘+`/`⌘-`/`⌘0`/`0`/`Escape` + focus return, reduced-motion instant snap,
//! Aiden palette/type tokens, and a graceful recovery dialog on invalid/oversized diagrams).

use aiden_markdown::MarkdownTheme;
use aiden_markdown::code_block::{COPIED, COPY_CODE, inline_action_button};
use aiden_theme::generated::RADII;
use aiden_transcript_core::effects::TranscriptEffect;
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::motion::Motion;
use aiden_ui::{Pal, Type};
use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::mermaid::{MermaidError, try_drawing};
use rune_kit::{ImageZoom, Kit, Preview};

use crate::host::TranscriptHost;

/// Root key of the Mermaid diagram lightbox overlay.
pub const MERMAID_LIGHTBOX_KEY: &str = "mermaid-diagram-lightbox";
/// Key of the Mermaid lightbox's Copy-source button.
pub const MERMAID_LIGHTBOX_COPY_KEY: &str = "mermaid-lightbox-copy";
/// Key of the fallback error dialog shown if a diagram fails to render in the lightbox.
pub const MERMAID_LIGHTBOX_ERROR_KEY: &str = "mermaid-lightbox-error";
/// Accessible close label for the spring-zoom Mermaid lightbox.
pub const CLOSE_DIAGRAM_PREVIEW: &str = "Close diagram preview";

/// Open Mermaid diagram lightbox state stored on [`crate::TranscriptUi`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MermaidLightbox {
    pub doc_key: String,
    pub block: usize,
    pub title: String,
    pub source: String,
    pub trigger_key: String,
}

/// [`ImageZoom`] wrapper implementing [`Clone`] (resetting transient gesture/glide state on clone)
/// so [`crate::TranscriptUi`] stays `Clone` without placing `ImageZoom` behind a `RefCell`.
#[derive(Default)]
pub struct MermaidZoomSlot(pub ImageZoom);

impl Clone for MermaidZoomSlot {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Opens the spring-zoom lightbox for a rendered Mermaid diagram, clearing any competing image
/// lightbox and resetting zoom to fit.
pub fn open<H: TranscriptHost + 'static>(host: &mut H, lightbox: MermaidLightbox) {
    let ui = host.transcript_ui_mut();
    ui.expanded_image = None;
    ui.image_context_menu = None;
    ui.mermaid_zoom.0.reset();
    ui.mermaid_lightbox = Some(lightbox);
}

/// Closes the Mermaid diagram lightbox and resets zoom state.
pub fn close<H: TranscriptHost + 'static>(host: &mut H) {
    let ui = host.transcript_ui_mut();
    ui.mermaid_lightbox = None;
    ui.mermaid_zoom.0.reset();
}

/// Advances any active spring zoom/pan glide on the Mermaid lightbox. Returns `false` with zero
/// work whenever the lightbox is closed or resting.
pub fn poll<H: TranscriptHost + 'static>(host: &mut H, tx: &mut Tx) -> bool {
    if host.transcript_ui().mermaid_lightbox.is_none() {
        return false;
    }
    host.transcript_ui_mut().mermaid_zoom.0.poll(tx.clock(), tx)
}

/// Renders the Mermaid diagram lightbox overlay when open, or `None` when closed.
pub fn lightbox_overlay<H: TranscriptHost + 'static>(
    host: &H,
    theme: &MarkdownTheme,
    viewport: (f32, f32),
) -> Option<El> {
    let lb = host.transcript_ui().mermaid_lightbox.as_ref()?.clone();
    let p = &theme.pal;
    let t = &theme.ty;
    let max_w = (viewport.0 * 0.88).clamp(320.0, 1440.0);
    let md_style = theme.style();

    match try_drawing(&lb.source, &md_style, max_w) {
        Ok(drawing) => {
            let pad = 16.0;
            let surface = flatten_over(p.window_base, p.well);
            let natural = [(drawing.size[0] + pad * 2.0).max(160.0), (drawing.size[1] + pad * 2.0).max(120.0)];
            let canvas = col()
                .key(format!("{MERMAID_LIGHTBOX_KEY}-canvas"))
                .w_full()
                .h_full()
                .padding(pad)
                .items_center()
                .justify_center()
                .radius(RADII.card)
                .fill(surface)
                .border(1.0, p.separator)
                .border_layout()
                .child(drawing.el);

            let copied_key = format!("{}#mermaid-lightbox-{}", lb.doc_key, lb.block);
            let copied = host.transcript_ui().copied.as_ref().is_some_and(|(k, _)| k == &copied_key);
            let bar_fill = flatten_over(p.window_base, p.popover);
            let title_pill = row()
                .key(format!("{MERMAID_LIGHTBOX_KEY}-title"))
                .items_center()
                .px(10.0)
                .py(5.0)
                .radius(RADII.pill)
                .fill(bar_fill)
                .border(1.0, p.separator)
                .border_layout()
                .child(text(lb.title.clone()).font(t.small_strong).color(p.text).nowrap());
            let copy_source = lb.source.clone();
            let copy_pill = row()
                .key(format!("{MERMAID_LIGHTBOX_KEY}-copy-pill"))
                .items_center()
                .padding(2.0)
                .radius(RADII.pill)
                .fill(bar_fill)
                .border(1.0, p.separator)
                .border_layout()
                .child(inline_action_button::<H>(
                    MERMAID_LIGHTBOX_COPY_KEY.to_owned(),
                    if copied { COPIED } else { COPY_CODE },
                    if copied { &aiden_icons::lucide::CHECK } else { &aiden_icons::lucide::COPY },
                    None,
                    Some(if copied { COPIED } else { COPY_CODE }),
                    move |h: &mut H, tx: &mut Tx| {
                        h.transcript_effect(TranscriptEffect::CopyText(copy_source.clone()), tx);
                        let now = h.now_ms();
                        h.transcript_ui_mut().copied = Some((copied_key.clone(), now));
                    },
                    theme,
                ));

            let kit = preview_kit(p, t);
            let preview = Preview::<H>::new(|h: &mut H| &mut h.transcript_ui_mut().mermaid_zoom.0, natural, canvas)
                .label(format!("{} preview", lb.title))
                .focus_return(lb.trigger_key.clone())
                .icons(&aiden_icons::lucide::MINUS, &aiden_icons::lucide::PLUS)
                .labels("Zoom out", "Zoom to fit", "Zoom in", CLOSE_DIAGRAM_PREVIEW)
                .bar_fill(bar_fill)
                .leading(title_pill)
                .trailing(copy_pill)
                .on_close(|h: &mut H, _tx: &mut Tx| close(h))
                .build(&host.transcript_ui().mermaid_zoom.0, &kit, [viewport.0, viewport.1], theme.reduced_motion);

            Some(
                el().key(MERMAID_LIGHTBOX_KEY)
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .fill(p.scrim)
                    .child(preview),
            )
        }
        Err(err) => Some(error_fallback_dialog(host, &lb, &err, theme, viewport)),
    }
}

/// Graceful error recovery dialog if a lightbox opens on unsupported, malformed, or oversized
/// Mermaid source: shows a clear explanation plus the raw source and Copy button.
fn error_fallback_dialog<H: TranscriptHost + 'static>(
    host: &H,
    lb: &MermaidLightbox,
    err: &MermaidError,
    theme: &MarkdownTheme,
    viewport: (f32, f32),
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let desc = format_mermaid_error(err);
    let copied_key = format!("{}#mermaid-lightbox-{}", lb.doc_key, lb.block);
    let copied = host.transcript_ui().copied.as_ref().is_some_and(|(k, _)| k == &copied_key);
    let copy_source = lb.source.clone();
    let body = col()
        .key(format!("{MERMAID_LIGHTBOX_ERROR_KEY}-body"))
        .w_full()
        .gap(12.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(text("Mermaid source").font(t.small_strong).color(p.text2))
                .child(inline_action_button::<H>(
                    MERMAID_LIGHTBOX_COPY_KEY.to_owned(),
                    if copied { COPIED } else { COPY_CODE },
                    if copied { &aiden_icons::lucide::CHECK } else { &aiden_icons::lucide::COPY },
                    None,
                    Some(if copied { COPIED } else { COPY_CODE }),
                    move |h: &mut H, tx: &mut Tx| {
                        h.transcript_effect(TranscriptEffect::CopyText(copy_source.clone()), tx);
                        let now = h.now_ms();
                        h.transcript_ui_mut().copied = Some((copied_key.clone(), now));
                    },
                    theme,
                )),
        )
        .child(
            col()
                .w_full()
                .padding(12.0)
                .radius(RADII.card)
                .fill(p.well)
                .child(text(lb.source.clone()).font(theme.code_font()).color(p.text).selectable(true).wrap()),
        );
    let frame = DialogFrame {
        key: MERMAID_LIGHTBOX_ERROR_KEY,
        title: &lb.title,
        description: Some(&desc),
        size: DialogSize::Wide,
        layer: DialogLayer::Modal,
        viewport,
    };
    dialog::<H>(
        frame,
        &DialogState::new(),
        body,
        None,
        |h: &mut H, _tx: &mut Tx| close(h),
        &Motion::new(theme.reduced_motion),
        p,
        t,
    )
    .focus_return(lb.trigger_key.clone())
}

/// Human-readable message for a [`MermaidError`].
pub fn format_mermaid_error(err: &MermaidError) -> String {
    match err {
        MermaidError::Empty => "This Mermaid block is empty.".to_owned(),
        MermaidError::UnsupportedDiagram { header } => {
            format!("Diagram type \"{header}\" isn't supported for native rendering yet.")
        }
        MermaidError::NoItems { diagram, .. } => {
            format!("Couldn't render this {diagram} diagram — check its syntax or copy the source below.")
        }
        MermaidError::ItemLimitExceeded { diagram, limit, .. } => {
            format!("This {diagram} diagram exceeds the {limit}-item rendering limit.")
        }
        _ => "Couldn't render this Mermaid diagram.".to_owned(),
    }
}

/// Builds a `rune_kit::Kit` derived strictly from Aiden's active `Pal` & `Type` tokens so the
/// lightbox controls bar, borders, focus rings, and text match every Aiden theme preset.
fn preview_kit(p: &Pal, t: &Type) -> Kit {
    let mut k = Kit::neutral(p.dark);
    let surface = flatten_over(p.window_base, p.popover);
    k.c.bg_base = p.window_base;
    k.c.layer_01 = surface;
    k.c.layer_02 = flatten_over(surface, p.control);
    k.c.surface_hover = p.list_hover;
    k.c.surface_weak = p.control;
    k.c.text_base = p.text;
    k.c.text_muted = p.text2;
    k.c.text_faint = p.text3;
    k.c.text_accent = p.accent_text;
    k.c.border_base = p.separator;
    k.c.border_weak = p.separator;
    k.c.border_focus = p.focus_ring;
    k.c.std_icon = p.text2;
    k.ty.ui = t.small;
    k.ty.ui_medium = t.small_strong;
    k.ty.body = t.regular;
    k.ty.mono = t.code;
    k.glyph.close = &aiden_icons::lucide::X;
    k
}

fn flatten_over(base: Color, top: Color) -> Color {
    let a = top.a.clamp(0.0, 1.0);
    let mix = |under: f32, above: f32| under + (above - under) * a;
    Color { r: mix(base.r, top.r), g: mix(base.g, top.g), b: mix(base.b, top.b), a: 1.0 }
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use aiden_markdown::mermaid::EXPAND_DIAGRAM;
    use aiden_rune_test::Harness;
    use serde_json::json;

    use super::*;
    use crate::fakes::FakeHost;

    fn mount_mermaid_chat(content: &str, reduced: bool) -> Harness<FakeHost> {
        let mut host = FakeHost::new(
            "mermaid-chat",
            FakeHost::messages(json!([
                {
                    "id": "m1",
                    "role": "assistant",
                    "content": content,
                    "createdAt": 1
                }
            ])),
        );
        host.reduced = reduced;
        crate::sync(&mut host);
        Harness::mount(host, |s, cx| crate::view(s, cx), (1000.0, 720.0), false)
    }

    #[test]
    fn transcript_renders_mermaid_and_opens_keyboard_accessible_spring_zoom_lightbox() {
        let mut h = mount_mermaid_chat("```mermaid\nflowchart LR\n  A[Client] --> B[Server]\n```\n", false);
        assert!(h.by_role("figure", "Flowchart").is_some(), "native GPU Mermaid figure mounted in transcript");
        let expand = h.by_role("button", EXPAND_DIAGRAM).expect("Expand diagram button");
        let expand_key = expand.key().to_owned();
        h.click_node(&expand);
        h.settle();

        assert!(h.state().ui.mermaid_lightbox.is_some(), "lightbox opened");
        assert!(h.by_role("dialog", "Flowchart preview").is_some(), "accessible lightbox dialog mounted");
        assert!(h.by_role("button", CLOSE_DIAGRAM_PREVIEW).is_some(), "close button rendered");

        // Zoom in via the zoom-in button: spring starts gliding (reduced_motion == false).
        let zoom_in = h.by_role("button", "Zoom in").expect("Zoom in button");
        h.click_node(&zoom_in);
        assert!(h.state().ui.mermaid_zoom.0.owns_escape(), "zoom target is above fit");
        assert!(h.state().ui.mermaid_zoom.0.gliding(), "spring glide runs when reduced motion is off");

        // First Escape fits back out instead of closing while zoomed in.
        h.press("Escape");
        assert!(h.state().ui.mermaid_lightbox.is_some(), "first Escape while zoomed fits rather than closing");
        assert!(!h.state().ui.mermaid_zoom.0.owns_escape(), "Escape reset zoom goal back to fit");

        // Second Escape closes the lightbox and returns focus to the triggering Expand button.
        h.press("Escape");
        h.settle();
        assert!(h.state().ui.mermaid_lightbox.is_none(), "second Escape closes lightbox");
        assert_eq!(h.focused().as_deref(), Some(expand_key.as_str()), "focus returned to Expand button");
    }

    #[test]
    fn reduced_motion_snaps_zoom_immediately_without_spring_glide() {
        let mut h = mount_mermaid_chat("```mermaid\nsequenceDiagram\n  Alice->>Bob: Hello\n```\n", true);
        let expand = h.by_role("button", EXPAND_DIAGRAM).expect("Expand diagram button");
        h.click_node(&expand);
        h.settle();

        let before = h.state().ui.mermaid_zoom.0.scale();
        let zoom_in = h.by_role("button", "Zoom in").expect("Zoom in button");
        h.click_node(&zoom_in);
        assert!(!h.state().ui.mermaid_zoom.0.gliding(), "reduced motion must snap without gliding");
        assert!(h.state().ui.mermaid_zoom.0.scale() > before, "scale snapped immediately");
    }

    #[test]
    fn invalid_mermaid_in_transcript_falls_back_and_lightbox_error_dialog_is_graceful() {
        let mut h = mount_mermaid_chat("```mermaid\nkanban\n  todo[Task]\n```\n", true);
        assert!(h.by_role("button", EXPAND_DIAGRAM).is_none(), "invalid mermaid falls back to source block");
        assert!(
            h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("kanban"))),
            "fallback displays raw Mermaid text cleanly"
        );

        // Even if the lightbox is opened directly on an invalid diagram, it degrades cleanly to
        // a recovery dialog with source and Close instead of panicking or painting blank.
        h.update(|s, _tx| {
            open(
                s,
                MermaidLightbox {
                    doc_key: "m1".to_owned(),
                    block: 0,
                    title: "Mermaid diagram".to_owned(),
                    source: "kanban\n  todo[Task]".to_owned(),
                    trigger_key: "fallback-trigger".to_owned(),
                },
            );
        });
        h.settle();
        assert!(h.by_key(MERMAID_LIGHTBOX_ERROR_KEY).is_some(), "graceful error dialog shown");
        assert!(h.by_key(MERMAID_LIGHTBOX_COPY_KEY).is_some(), "Copy source remains available on error");
        h.press("Escape");
        h.settle();
        assert!(h.state().ui.mermaid_lightbox.is_none(), "Escape dismisses error fallback dialog");
    }
}
