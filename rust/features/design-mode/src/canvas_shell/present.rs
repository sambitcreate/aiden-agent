//! Present (`renderer/design/design-present.tsx`): one frame at a time fitted to the window, the
//! keys that step through them, and the bar along the bottom.

use aiden_design_core::app_frame::DESIGN_FRAME_HEADER_PX;
use aiden_design_core::schema::{DesignFrameKind, DesignViewport};
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Variant, opaque_over};
use aiden_ui::{Pal, ShapeExt as _, Type};
use rune::{El, LiveRegion, Tx, el, row, text};

use crate::canvas_core::canvas_keymap::CanvasKeyEvent;
use crate::canvas_core::canvas_viewport::{CANVAS_MAX_ZOOM, CANVAS_MIN_ZOOM};
use crate::canvas_shell::design_canvas_state::{DesignCanvasShell, DesignPresentation};
use crate::canvas_shell::design_canvas_view::HasDesignCanvasShell;

/// Key of the bar along the bottom while presenting.
pub const PRESENT_BAR_KEY: &str = "design-present-bar";

/// Share of the window kept clear around the frame.
const PRESENT_PADDING: f64 = 0.06;

/// Where a presentation moves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignPresentKey {
    Next,
    Previous,
    First,
    Last,
    Exit,
}

/// What a key does while presenting, or nothing.
#[must_use]
pub fn presentation_key(event: &CanvasKeyEvent) -> Option<DesignPresentKey> {
    if event.is_composing || event.meta_key || event.ctrl_key || event.alt_key {
        return None;
    }
    match event.key.as_str() {
        "Escape" => Some(DesignPresentKey::Exit),
        "ArrowRight" | "ArrowDown" | "PageDown" | " " | "Enter" => Some(DesignPresentKey::Next),
        "ArrowLeft" | "ArrowUp" | "PageUp" | "Backspace" => Some(DesignPresentKey::Previous),
        "Home" => Some(DesignPresentKey::First),
        "End" => Some(DesignPresentKey::Last),
        _ => None,
    }
}

/// Whether `kind` has a title row, which a presentation leaves out.
pub(crate) const fn has_title_row(kind: DesignFrameKind) -> bool {
    matches!(
        kind,
        DesignFrameKind::File
            | DesignFrameKind::Artifact
            | DesignFrameKind::Image
            | DesignFrameKind::App
            | DesignFrameKind::Component
    )
}

impl DesignPresentation {
    /// The frame shown now.
    #[must_use]
    pub fn shown_id(&self) -> &str {
        self.ids.get(self.index).map_or("", String::as_str)
    }
}

impl DesignCanvasShell {
    /// Runs a key or a button of the bar while presenting.
    pub fn step_presentation(&mut self, to: DesignPresentKey, tx: Option<&mut Tx>) {
        let Some(shown) = self.presentation.as_mut() else {
            return;
        };
        let last = shown.ids.len().saturating_sub(1);
        shown.index = match to {
            DesignPresentKey::Next => (shown.index + 1).min(last),
            DesignPresentKey::Previous => shown.index.saturating_sub(1),
            DesignPresentKey::First => 0,
            DesignPresentKey::Last => last,
            DesignPresentKey::Exit => {
                self.stop_presenting(tx);
                return;
            }
        };
        // A frame entered on one slide isn't entered on the next.
        if !shown.single {
            self.entered = None;
        }
        self.fit_presented();
        self.focus_canvas(tx, false);
        self.sync_effects();
    }

    /// Fits the presented frame to the window. The chat's own view isn't told, so the canvas
    /// comes back where the person left it.
    pub fn fit_presented(&mut self) {
        let Some(shown) = self.presentation.as_ref() else {
            return;
        };
        let (view_w, view_h) = self.view_size;
        let Some(frame) =
            self.shown_doc().and_then(|doc| doc.frames.into_iter().find(|frame| frame.id == shown.shown_id()))
        else {
            return;
        };
        let (mut top, mut height) = (frame.y, frame.h);
        if has_title_row(frame.kind) && height > DESIGN_FRAME_HEADER_PX as f64 {
            top += DESIGN_FRAME_HEADER_PX as f64;
            height -= DESIGN_FRAME_HEADER_PX as f64;
        }
        if frame.w <= 0.0 || height <= 0.0 || view_w <= 0.0 || view_h <= 0.0 {
            return;
        }
        let room = 1.0 + PRESENT_PADDING;
        let zoom = (view_w / (frame.w * room)).min(view_h / (height * room)).clamp(CANVAS_MIN_ZOOM, CANVAS_MAX_ZOOM);
        self.viewport = DesignViewport {
            x: view_w / 2.0 - (frame.x + frame.w / 2.0) * zoom,
            y: view_h / 2.0 - (top + height / 2.0) * zoom,
            zoom,
        };
    }

    /// A presentation whose frames have all gone away ends.
    pub(crate) fn settle_presentation(&mut self) {
        let Some(shown) = self.presentation.as_ref() else {
            return;
        };
        if let Some(doc) = self.shown_doc()
            && !doc.frames.iter().any(|frame| shown.ids.contains(&frame.id))
        {
            self.stop_presenting(None);
        }
    }
}

/// The bar along the bottom: where the presentation is, the steps, and the way out.
pub(crate) fn present_bar<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    shown: &DesignPresentation,
    p: &Pal,
    t: &Type,
) -> El {
    let title = state
        .shown_doc()
        .and_then(|doc| doc.frames.into_iter().find(|frame| frame.id == shown.shown_id()))
        .map_or_else(String::new, |frame| frame.title);
    let step = |key: &'static str, label: &'static str, glyph, to: DesignPresentKey, disabled: bool| {
        Button::<S>::new(key, label)
            .variant(Variant::Transparent)
            .icon(glyph)
            .icon_only()
            .disabled(disabled)
            .on_press(move |s: &mut S, tx: &mut Tx| s.shell_mut().step_presentation(to, Some(tx)))
            .build(p, t)
            .help(label)
    };
    let label = if shown.single { "Full window" } else { "Presentation" };
    let mut bar = row()
        .key(PRESENT_BAR_KEY)
        .role("toolbar")
        .label(label)
        .items_center()
        .gap(4.0)
        .padding(4.0)
        .button_shape()
        .fill(opaque_over(p.glass, p.window_base));
    if !shown.single {
        let first = shown.index == 0;
        bar = bar.child(step(
            "design-present-previous",
            "Previous frame",
            &lucide::CHEVRON_LEFT,
            DesignPresentKey::Previous,
            first,
        ));
    }
    let place = if shown.single {
        title
    } else {
        let at = format!("{} of {}", shown.index + 1, shown.ids.len());
        if title.is_empty() { at } else { format!("{at} · {title}") }
    };
    bar = bar.child(
        text(place)
            .key("design-present-place")
            .role("status")
            .live_region(LiveRegion::Polite)
            .font(t.regular)
            .color(if shown.single { p.text2 } else { p.text })
            .px(8.0)
            .min_w(0.0)
            .truncate(),
    );
    if !shown.single {
        let last = shown.index + 1 >= shown.ids.len();
        bar =
            bar.child(step("design-present-next", "Next frame", &lucide::CHEVRON_RIGHT, DesignPresentKey::Next, last));
    }
    let (exit, word) = if shown.single { ("Close full window", "Close") } else { ("Stop presenting", "Exit") };
    bar = bar.child(el().w(1.0).h(20.0).mx(4.0).fill(p.separator).a11y_hidden()).child(
        Button::<S>::new("design-present-exit", word)
            .aria_label(exit)
            .variant(Variant::Transparent)
            .icon(&lucide::X)
            .on_press(|s: &mut S, tx: &mut Tx| s.shell_mut().stop_presenting(Some(tx)))
            .build(p, t)
            .help(format!("{exit} (Esc)")),
    );
    row().pin(Some(12.0), None, Some(12.0), Some(16.0)).justify_center().raise().child(bar)
}
