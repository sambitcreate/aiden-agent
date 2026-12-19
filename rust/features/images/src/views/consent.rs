//! What a run will send, before anything is sent (`consent-sheet.tsx`).

use aiden_create_images::run_types::ImageRunConsentPlan;
use aiden_create_images::schema::IMAGE_WORKFLOW_LIMITS;
use aiden_theme::generated::RADII;
use aiden_ui::components::overlay::{DialogActions, DialogFrame, DialogLayer, DialogSize, dialog, dialog_footer};
use rune::{El, col, text};

use super::secondary;
use crate::core::run_view::{consent_title, reference_summary, request_count_label, scope_note};
use crate::host::{ImagesHost, Look, on};
use crate::state::editor::Editor;

pub const CONSENT_KEY: &str = "images-consent";

fn summary(plan: &ImageRunConsentPlan, look: &Look) -> El {
    let Look { p, t, .. } = look;
    let note = |s: String| secondary(s, p, t).wrap();
    let mut body = col().w_full().gap(12.0);
    if let Some(scope) = scope_note(&plan.scope) {
        body = body.child(note(scope));
    }
    let mut list = col().role("list").label("Image requests").w_full().gap(8.0);
    for request in &plan.requests {
        let name = format!("{} · {}", request.provider_label, request.model_label);
        let mut item = col()
            .key(format!("images-consent-{}-{}", request.node_id, request.variant))
            .role("listitem")
            .gap(2.0)
            .radius(RADII.control)
            .fill(p.control)
            .px(12.0)
            .py(8.0)
            .child(text(name).font(t.strong).color(p.text).wrap());
        if let Some(references) = reference_summary(request) {
            item = item.child(note(references));
        }
        list = list.child(item);
    }
    body = body.child(list);
    if plan.requests.iter().any(|request| request.pending_reference_count > 0) {
        body = body.child(note(format!(
            "Up to {} reference images per request, including images from earlier steps.",
            IMAGE_WORKFLOW_LIMITS.max_references
        )));
    }
    body.child(note("Estimate unavailable. The cost each request reports is shown after it finishes.".to_owned()))
        .child(note("Each request is sent once. Aiden never retries a paid request automatically.".to_owned()))
}

pub fn view<H: ImagesHost>(h: &H, editor: &Editor) -> Option<El> {
    let look = h.images_look();
    let Look { p, t, m, viewport } = look;
    let plan = editor.plan.as_ref().filter(|_| editor.consent_dialog.open)?;
    let state = &editor.consent_dialog;
    let footer = dialog_footer(
        DialogActions {
            key: CONSENT_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some("Generate"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(on::<H>(|ui, cx| ui.cancel_run(cx))),
            on_confirm: Box::new(on::<H>(|ui, _| ui.confirm_run())),
        },
        state,
        &p,
        &t,
    );
    let description = format!("Generating sends {} and may incur charges.", request_count_label(plan.total_requests));
    let frame = DialogFrame {
        key: CONSENT_KEY,
        title: &consent_title(plan.total_requests),
        description: Some(&description),
        size: DialogSize::Default,
        layer: DialogLayer::Modal,
        viewport,
    };
    Some(dialog(frame, state, summary(plan, &look), Some(footer), on::<H>(|ui, cx| ui.cancel_run(cx)), &m, &p, &t))
}
