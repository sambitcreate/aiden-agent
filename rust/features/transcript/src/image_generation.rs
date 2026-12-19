//! The "Lens" placeholder that holds a generated image's place in the chat while
//! `generate_image` runs, then reveals the image when it arrives
//! (`renderer/components/image-generation-placeholder.tsx`, `.image-scan*` in `styles.css`), and
//! which call owns which arriving image (`renderer/lib/image-generation-slots.ts`).
//!
//! - A placeholder exists only for a live reply's `generate_image` step that is running. A pending
//!   step is still receiving its arguments and an approval shows its card instead.
//! - It claims only images placed on its own call. The first is revealed inside the placeholder;
//!   the call's other images wait until the reveal ends, then all show as ordinary attachments.
//! - Once an image arrived the placeholder never returns to scanning, even if the list briefly
//!   drops it. A step that fails, is cancelled or completes without an image drops it.
//! - Settled replies never show placeholders.

use std::collections::{BTreeMap, BTreeSet};

use aiden_image_generation::aspect_ratio::ImageAspectRatio;
use aiden_image_generation::placeholder_spec::{
    IMAGE_SCAN_SPEC, image_scan_elapsed_label, image_scan_period_ms, placeholder_aspect_ratio,
};
use aiden_image_generation::types::ImageGenerationProviderId;
use aiden_markdown::MarkdownTheme;
use aiden_protocol::{AgentStep, AgentStepStatus, AgentToolStep, Attachment, AttachmentKind, GenerationTimeline};
use aiden_theme::generated::RADII;
use rune::{Anim, Color, Curve, Easing, El, LoopSpec, Shape, SurfaceFit, Transition, canvas_with, col, el, row, text};

use crate::host::{AttachmentImage, TranscriptHost};

/// `GENERATE_IMAGE_TOOL_NAME`.
pub const GENERATE_IMAGE_TOOL_NAME: &str = "generate_image";
/// How long after the reveal animation its images join the reply.
const REVEAL_GRACE_MS: f64 = 40.0;

/// What a placeholder remembers between frames (`ImageGenerationSlotEntry`).
#[derive(Clone, Debug, PartialEq)]
pub struct SlotEntry {
    /// When the transcript first saw the step running: a fallback start.
    pub first_seen_at: f64,
    /// The image being revealed, kept so a handoff gap never resumes scanning.
    pub arrived: Option<Attachment>,
    /// When that image arrived: it stops the caption's clock and times the reveal.
    pub arrived_at: Option<f64>,
}

/// One placeholder to draw (`ImageGenerationSlot`).
#[derive(Clone, Debug, PartialEq)]
pub struct ImageGenerationSlot {
    /// The timeline step.
    pub step_id: String,
    /// The public call id, which anchors the slot at its activity row.
    pub tool_call_id: String,
    /// The requested shape.
    pub aspect_ratio: ImageAspectRatio,
    /// "fal · Nano Banana Pro" when the step names its model.
    pub model_label: Option<String>,
    /// When the step started.
    pub started_at: f64,
    /// The generated image being revealed.
    pub arrived: Option<Attachment>,
    /// When it arrived.
    pub arrived_at: Option<f64>,
}

/// The live reply's placeholder state, kept by [`crate::sync`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageSlotsUi {
    /// By step id.
    pub entries: BTreeMap<String, SlotEntry>,
    /// Steps whose reveal finished; their images now show as attachments.
    pub revealed: BTreeSet<String>,
}

/// What [`reconcile`] reads.
#[derive(Clone, Copy, Debug)]
pub struct SlotsInput<'a> {
    /// The live reply's timeline.
    pub timeline: Option<&'a GenerationTimeline>,
    /// The live reply's images.
    pub attachments: &'a [Attachment],
    /// Attachment id → the public id of the call that produced it.
    pub placements: &'a BTreeMap<String, String>,
    /// Host ms.
    pub now: f64,
}

/// What [`reconcile`] answers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Slots {
    /// The entries to remember.
    pub entries: BTreeMap<String, SlotEntry>,
    /// The placeholders, in timeline order.
    pub slots: Vec<ImageGenerationSlot>,
    /// Images shown inside, or held back by, a placeholder rather than in the grid.
    pub hidden_attachment_ids: BTreeSet<String>,
}

fn image_model_parts(target: Option<&str>) -> Option<(&'static str, String)> {
    let target = target?;
    let (provider, id) = target.split_once('/')?;
    if id.is_empty() {
        return None;
    }
    let provider = ImageGenerationProviderId::parse(provider)?;
    let name = aiden_image_generation::catalog::curated_image_models(provider)
        .iter()
        .find(|entry| entry.id == id)
        .map(|entry| entry.name.clone())
        .unwrap_or_else(|| id.rsplit('/').next().unwrap_or(id).to_owned());
    Some((provider.display_name(), name))
}

/// `imageGenerationModelLabel`: "Provider · Model" for a `<provider>/<model id>` target with a
/// known image provider.
pub fn image_generation_model_label(target: Option<&str>) -> Option<String> {
    image_model_parts(target).map(|(provider, name)| format!("{provider} · {name}"))
}

/// `imageGenerationModelName`: just the model's display name.
pub fn image_generation_model_name(target: Option<&str>) -> Option<String> {
    image_model_parts(target).map(|(_, name)| name)
}

fn generate_steps(timeline: Option<&GenerationTimeline>) -> impl Iterator<Item = &AgentToolStep> {
    timeline.into_iter().flat_map(|t| &t.steps).filter_map(|step| match step {
        AgentStep::Tool(tool) if tool.tool_name == GENERATE_IMAGE_TOOL_NAME => Some(tool),
        _ => None,
    })
}

/// `reconcileImageGenerationSlots` for a live reply.
pub fn reconcile(ui: &ImageSlotsUi, input: SlotsInput<'_>) -> Slots {
    let mut out = Slots::default();
    // An image a step already revealed (or is revealing) stays that step's.
    let mut claimed_by: BTreeMap<String, String> = ui
        .entries
        .iter()
        .filter_map(|(step, entry)| entry.arrived.as_ref().map(|image| (image.id.clone(), step.clone())))
        .collect();
    for step in generate_steps(input.timeline) {
        let previous = ui.entries.get(&step.id);
        if ui.revealed.contains(&step.id) {
            // Keep the claim so no later placeholder can take this image.
            if let Some(entry) = previous {
                out.entries.insert(step.id.clone(), entry.clone());
            }
            continue;
        }
        let running = step.status == AgentStepStatus::Running;
        let mut entry = match previous {
            Some(entry) => entry.clone(),
            // Only a running call opens a placeholder; one first seen already finished (a reload,
            // a fast provider) shows its image as usual.
            None if running => SlotEntry { first_seen_at: input.now, arrived: None, arrived_at: None },
            None => continue,
        };
        let own: Vec<&Attachment> = input
            .attachments
            .iter()
            .filter(|image| {
                image.kind == AttachmentKind::Image
                    && input.placements.get(&image.id) == Some(&step.tool_call_id)
                    && claimed_by.get(&image.id).is_none_or(|owner| *owner == step.id)
            })
            .collect();
        if entry.arrived.is_none()
            && let Some(first) = own.first()
        {
            entry.arrived = Some((*first).clone());
            entry.arrived_at = Some(input.now);
            claimed_by.insert(first.id.clone(), step.id.clone());
        }
        if !running && !(entry.arrived.is_some() && step.status == AgentStepStatus::Completed) {
            continue;
        }
        out.entries.insert(step.id.clone(), entry.clone());
        if let Some(arrived) = &entry.arrived {
            out.hidden_attachment_ids.insert(arrived.id.clone());
            // A call's other images wait for the reveal, so none shows above it.
            out.hidden_attachment_ids.extend(own.iter().map(|image| image.id.clone()));
        }
        let detail = step.detail.as_ref().map(|detail| aiden_json::Value::from(detail.as_str()));
        out.slots.push(ImageGenerationSlot {
            step_id: step.id.clone(),
            tool_call_id: step.tool_call_id.clone(),
            aspect_ratio: placeholder_aspect_ratio(detail.as_ref()),
            model_label: image_generation_model_label(step.target.as_ref().map(|target| target.as_str())),
            started_at: if step.started_at.is_finite() && step.started_at > 0.0 {
                step.started_at
            } else {
                entry.first_seen_at
            },
            arrived: entry.arrived,
            arrived_at: entry.arrived_at,
        });
    }
    out
}

/// Keeps the placeholders of the live reply: remembers arrivals, ends reveals, and answers the
/// next host time one of them changes (a caption second, the end of a reveal).
pub(crate) fn sync(ui: &mut ImageSlotsUi, input: Option<SlotsInput<'_>>, reduced: bool) -> Option<f64> {
    let Some(input) = input else {
        *ui = ImageSlotsUi::default();
        return None;
    };
    let reveal_ms = reveal_duration_ms(reduced) + REVEAL_GRACE_MS;
    let mut slots = reconcile(ui, input);
    ui.entries = slots.entries;
    let mut next: Option<f64> = None;
    let mut soon = |at: f64| next = Some(next.map_or(at, |n: f64| n.min(at)));
    for slot in std::mem::take(&mut slots.slots) {
        match slot.arrived_at {
            Some(at) if input.now >= at + reveal_ms => {
                ui.revealed.insert(slot.step_id);
            }
            Some(at) => soon(at + reveal_ms),
            None => {
                let tick = IMAGE_SCAN_SPEC.caption_tick_ms as f64;
                let elapsed = (input.now - slot.started_at).max(0.0);
                soon(input.now + tick - elapsed % tick);
            }
        }
    }
    // A revealed step that left the timeline belongs to another reply.
    let steps: BTreeSet<&str> = generate_steps(input.timeline).map(|step| step.id.as_str()).collect();
    ui.revealed.retain(|step| steps.contains(step.as_str()));
    next
}

fn reveal_duration_ms(reduced: bool) -> f64 {
    (if reduced { IMAGE_SCAN_SPEC.arrival_fade_ms } else { IMAGE_SCAN_SPEC.arrival_slide_ms }) as f64
}

/// The scan's pass: `cubic-bezier(0.55, 0.06, 0.3, 1)` over the first 78 % of a period, then a
/// rest (`@keyframes image-scan-window`), sampled because the rest has no single curve.
const SCAN_PASS: Easing = Easing::Piecewise(&[
    [0.0, 0.0],
    [0.0735, 0.0211],
    [0.1343, 0.0602],
    [0.1845, 0.1146],
    [0.2261, 0.1816],
    [0.261, 0.2585],
    [0.2914, 0.3428],
    [0.3191, 0.4317],
    [0.3461, 0.5225],
    [0.3746, 0.6126],
    [0.4064, 0.6994],
    [0.4436, 0.7802],
    [0.4881, 0.8522],
    [0.542, 0.9129],
    [0.6073, 0.9595],
    [0.686, 0.9894],
    [0.78, 1.0],
    [1.0, 1.0],
]);

/// The placeholder's box: the requested shape within 360 × 320.
pub fn placeholder_size(ratio: ImageAspectRatio) -> [f32; 2] {
    let width = IMAGE_SCAN_SPEC.max_width.min(IMAGE_SCAN_SPEC.max_height * ratio.value());
    [width as f32, (width / ratio.value()) as f32]
}

/// The dot grid: one dot of `radius` in the middle of every 12-point cell.
fn dots(radius: f32, color: Color) -> El {
    let pitch = IMAGE_SCAN_SPEC.dot_pitch as f32;
    canvas_with(move |[width, height], _scale| {
        let mut shape = Shape::new();
        let mut y = pitch;
        while y - radius < height {
            let mut x = pitch;
            while x - radius < width {
                shape = shape.rounded_rect([x - radius, y - radius, radius * 2.0, radius * 2.0], radius, color);
                x += pitch;
            }
            y += pitch;
        }
        shape
    })
    .a11y_hidden()
}

/// The accent hairline (`.image-scan-edge::after`, `.image-scan-cover::before`).
fn hairline(width: f32, accent: Color) -> El {
    el().w(width * 0.88)
        .h(IMAGE_SCAN_SPEC.edge_thickness as f32)
        .radius(1.0)
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0.0, accent.alpha(0.0)), (0.22, accent), (0.78, accent), (1.0, accent.alpha(0.0))],
        )
        .glow_shadow(accent)
}

trait Glow {
    fn glow_shadow(self, accent: Color) -> Self;
}

impl Glow for El {
    /// `box-shadow: 0 0 10px 1px color-mix(in srgb, var(--accent) 45%, transparent)`.
    fn glow_shadow(self, accent: Color) -> Self {
        self.box_shadow(rune::Shadow {
            x: 0.0,
            y: 0.0,
            blur: IMAGE_SCAN_SPEC.edge_glow as f32,
            spread: 1.0,
            color: accent.alpha(0.45),
            inset: false,
        })
    }
}

/// `ImageScanPlaceholder`, keyed `{key}-image-scan-{step}`. `paused` stops the scan (scrolled
/// away, or the window is hidden); Reduce Motion rests it in its still pose.
pub fn view<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    slot: &ImageGenerationSlot,
    paused: bool,
    theme: &MarkdownTheme,
) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let reduced = theme.reduced_motion;
    let key = format!("{key}-image-scan-{}", slot.step_id);
    let [width, height] = placeholder_size(slot.aspect_ratio);
    let arriving = slot.arrived.is_some();
    let elapsed = (slot.arrived_at.unwrap_or_else(|| host.now_ms()) - slot.started_at).max(0.0) as i64;
    let period = image_scan_period_ms(elapsed) as f64 / 1000.0;
    let scanning = !reduced && !paused && !arriving;
    // Percentages of `styles.css` are of the moving element's own height, as Rune's slides are.
    let lens_height = height * IMAGE_SCAN_SPEC.lens_height as f32;
    let scan = |layer: El, from: f32, to: f32, still: f32, own: f32| {
        if scanning {
            layer.looping(LoopSpec::slide(period, [0.0, from], [0.0, to]).easing(SCAN_PASS))
        } else {
            layer.offset(0.0, still * own)
        }
    };
    let still = ((IMAGE_SCAN_SPEC.still_lens_position / IMAGE_SCAN_SPEC.lens_height) - 0.5) as f32;
    let travel = 1.0 / IMAGE_SCAN_SPEC.lens_height as f32;
    let lit = scan(
        dots(IMAGE_SCAN_SPEC.lit_dot_radius as f32, p.text.alpha(0.58)).absolute(0.0, 0.0).size(width, height),
        IMAGE_SCAN_SPEC.lens_height as f32,
        -1.0,
        -(still * IMAGE_SCAN_SPEC.lens_height as f32),
        height,
    );
    let lens = scan(
        el().key(format!("{key}-{}", if scanning { "lens-animate" } else { "lens-still" }))
            .absolute(0.0, 0.0)
            .size(width, lens_height)
            .clip_fade_linear(0.0, lens_height * 0.7, 0.0, lens_height * 0.04)
            .child(el().absolute(0.0, 0.0).size(width, lens_height).gradient(p.accent.alpha(0.0), p.accent.alpha(0.07)))
            .child(lit),
        -1.0,
        travel,
        still,
        lens_height,
    );
    let edge = scan(
        el().absolute(0.0, 0.0).size(width, lens_height).child(
            hairline(width, p.accent)
                .opacity(0.85)
                .absolute(width * 0.06, lens_height - IMAGE_SCAN_SPEC.edge_thickness as f32),
        ),
        -1.0,
        travel,
        still,
        lens_height,
    );
    let mut cover = el()
        .key(format!("{key}-cover"))
        .absolute(0.0, 0.0)
        .size(width, height)
        .fill(p.popover)
        .child(el().absolute(0.0, 0.0).size(width, height).fill(p.control))
        .child(dots(IMAGE_SCAN_SPEC.dot_radius as f32, p.text.alpha(0.14)).absolute(0.0, 0.0).size(width, height))
        .child(el().absolute(0.0, 0.0).size(width, height).radial_gradient(
            [0.5, 0.4],
            [width * 1.2, height * 0.9],
            [(0.0, p.background.alpha(0.0)), (0.55, p.background.alpha(0.0)), (1.0, p.background.alpha(0.7))],
        ))
        .child(lens)
        .child(edge);
    let mut frame = el()
        .key(key.clone())
        .role("image")
        .label(format!("Generating image, {}", slot.aspect_ratio.as_str()))
        .size(width, height)
        .clip_rounded(IMAGE_SCAN_SPEC.corner_radius as f32);
    if let Some(arrived) = &slot.arrived {
        if let AttachmentImage::Ready(image) = host.attachment_image(arrived) {
            // Never crop: a provider that ignores the requested ratio letterboxes.
            let mut result = el()
                .key(format!("{key}-result"))
                .absolute(0.0, 0.0)
                .size(width, height)
                .pixels_fit(image.pixels(), SurfaceFit::Fit);
            if reduced {
                let fade = Anim::new(Curve::tween(IMAGE_SCAN_SPEC.arrival_fade_ms as f32 / 1000.0, Easing::EASE_OUT));
                result = result.transition(Transition::opacity()).transition_motion(fade, fade);
            }
            frame = frame.child(result);
        }
        // The cover slides away under a bright edge, once.
        let [x1, y1, x2, y2] = IMAGE_SCAN_SPEC.arrival_easing.map(|v| v as f32);
        cover = cover
            .key(format!("{key}-cover-arrival"))
            .child(hairline(width, p.accent).opacity(0.9).absolute(width * 0.06, 0.0))
            .looping(
                LoopSpec::slide(IMAGE_SCAN_SPEC.arrival_slide_ms as f64 / 1000.0, [0.0, 0.0], [0.0, 1.0])
                    .easing(Easing::cubic(x1, y1, x2, y2)),
            )
            .loop_times(u32::from(!reduced));
    }
    frame = frame.child(cover.a11y_hidden());
    if !arriving {
        frame = frame.child(
            row()
                .pin(None, Some(10.0), Some(10.0), None)
                .radius(RADII.pill)
                .px(8.0)
                .py(2.0)
                .fill(p.popover.alpha(0.72))
                .child(text(slot.aspect_ratio.as_str()).font(t.mini.features(aiden_ui::typo::TABULAR)).color(p.text2))
                .a11y_hidden(),
        );
    }
    let mut live = el().size(6.0, 6.0).radius(RADII.pill).fill(p.accent).opacity(0.9).a11y_hidden();
    if scanning {
        live = live.looping(LoopSpec::opacity(1.4, 0.0, 1.0, 0.25 / 0.9));
    }
    let mut caption = row()
        .key(format!("{key}-caption"))
        .mt(6.0)
        .min_h(28.0)
        .w(width)
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .px(4.0)
        .child(live)
        .child(text(image_scan_elapsed_label(elapsed)).font(t.mini.features(aiden_ui::typo::TABULAR)).color(p.text3));
    if let Some(label) = &slot.model_label {
        caption = caption.child(text(format!("· {label}")).font(t.mini).color(p.text3).truncate().min_w(0.0));
    }
    col().key(format!("{key}-figure")).min_w(0.0).items_start().child(frame).child(caption)
}
