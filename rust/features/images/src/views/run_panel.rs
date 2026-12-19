//! The current run (`run-panel.tsx`).

use aiden_create_images::run_types::{AttemptSnapshot, AttemptState};
use aiden_ui::activity_mark::{self, ActivityMark, MarkProps};
use aiden_ui::components::button::Variant;
use aiden_ui::components::text::{badge, empty_state};
use rune::{El, LiveRegion, col, row, text};

use super::{Finish as _, secondary, small};
use crate::core::run_view::{RETRY_OPTIONS, attempt_detail, attempt_status, cost_label, run_headline};
use crate::host::{ImagesHost, Look};
use crate::state::editor::Editor;

/// An attempt's state and what to know about it. Not a live region: the run's headline is the one
/// place progress is announced.
pub(crate) fn attempt_badge(attempt: &AttemptSnapshot, look: &Look) -> El {
    let Look { p, t, .. } = look;
    let (label, color) = attempt_status(attempt);
    let mut out = col().min_w(0.0).items_start().gap(4.0).child(badge(label, color, false, p, t));
    if let Some(detail) = attempt_detail(attempt) {
        out = out.child(secondary(detail, p, t).wrap());
    }
    out
}

pub fn view<H: ImagesHost>(h: &H, editor: &Editor) -> El {
    let look = h.images_look();
    let Look { p, t, m, .. } = look;
    let Some(snapshot) = &editor.snapshot else {
        let description = "Choose Run All to generate images. Each run's progress shows here.";
        return empty_state("No runs yet", Some(description.to_owned()), None, true, &p, &t).role("none");
    };
    let running = editor.running();
    let mut header = row().w_full().items_center().gap(8.0);
    if running {
        let mark = MarkProps { size: 14.0, ..MarkProps::new(ActivityMark::TriStep) };
        header = header.child(activity_mark::view(mark, p.text2, m.reduced, h.images_clock()));
    }
    header = header.child(
        text(run_headline(&snapshot.run))
            .key("images-run-headline")
            .role("status")
            .live_region(LiveRegion::Polite)
            .font(t.strong)
            .color(p.text)
            .wrap()
            .grow(1.0)
            .min_w(0.0),
    );
    if running {
        header = header.child(small::<H>("images-run-stop", "Stop", Variant::Muted, |ui, _| ui.stop()).finish(h));
    }
    let titles = editor.node_titles();
    let mut list = col().role("list").label("Image requests in this run").w_full().gap(12.0);
    for attempt in snapshot.attempts.iter().filter(|attempt| attempt.provider.is_some()) {
        let title = titles.get(&attempt.node_id).cloned().unwrap_or_else(|| "Generate Image".to_owned());
        let key = format!("images-attempt-{}-{}", attempt.node_id, attempt.variant);
        let mut item = col()
            .key(key.clone())
            .role("listitem")
            .gap(4.0)
            .child(text(title).font(t.regular).color(p.text).truncate())
            .child(attempt_badge(attempt, &look));
        if let Some(cost) = cost_label(attempt) {
            item = item.child(secondary(cost, &p, &t));
        }
        let retryable =
            matches!(attempt.state, AttemptState::Failed | AttemptState::Cancelled | AttemptState::Interrupted);
        if !running && retryable {
            let mut retries = row().flex_wrap().gap(4.0);
            for (index, (kind, label, hint)) in RETRY_OPTIONS.into_iter().enumerate() {
                let node_id = attempt.node_id.clone();
                let retry = small::<H>(format!("{key}-retry-{index}"), label, Variant::Transparent, move |ui, _| {
                    ui.edit(|editor| editor.retry(&node_id, kind));
                });
                retries = retries.child(retry.disabled(editor.busy).finish(h).help(hint));
            }
            item = item.child(retries);
        }
        list = list.child(item);
    }
    col().key("images-run-panel").role("region").label("Run").w_full().gap(12.0).padding(12.0).child(header).child(list)
}
