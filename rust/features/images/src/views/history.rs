//! The workflow's generated images, newest run first (`history-panel.tsx`). No live region: the
//! run's headline is the editor's only status.

use aiden_ui::components::button::Variant;
use aiden_ui::components::text::empty_state;
use rune::{El, ScrollSpec, col, el, row};

use super::home::saved_footer;
use super::library::placeholders;
use super::picture::Thumb;
use super::{Finish as _, date, secondary, small};
use crate::core::gallery::{GalleryRunGroup, group_gallery_by_run, image_count_label, relative_time, run_state_label};
use crate::host::{ImagesHost, Look};
use crate::state::editor::Editor;
use crate::state::gallery::GalleryStatus;

fn grid() -> El {
    el().w_full().equal_columns(3).gap(6.0)
}

pub fn view<H: ImagesHost>(h: &H, editor: &Editor) -> El {
    let look = h.images_look();
    let Look { p, t, viewport, .. } = look;
    let gallery = &editor.gallery;
    let folder = &gallery.save_folder_label;
    let mut page = col().key("images-history").w_full().grow(1.0).min_h(0.0);
    if gallery.items.is_empty() {
        match gallery.status {
            GalleryStatus::Loading => {
                let loading = col().w_full().gap(12.0).padding(12.0);
                return loading.child(secondary("Loading images…", &p, &t)).child(placeholders(&look, grid()));
            }
            GalleryStatus::Error => {
                let again =
                    small::<H>("images-history-again", "Try Again", Variant::Muted, |ui, _| ui.refresh_gallery());
                return empty_state(
                    "Images couldn't be loaded",
                    Some("Your images are still saved. Try again in a moment.".to_owned()),
                    Some(again.finish(h)),
                    true,
                    &p,
                    &t,
                )
                .role("none");
            }
            GalleryStatus::Ready => {}
        }
        let saved = if folder.is_empty() { String::new() } else { format!(", and is saved to {folder}") };
        let description = format!("Run the workflow and every image it makes appears here{saved}.");
        page = page.child(empty_state("No images yet", Some(description), None, true, &p, &t).role("none").grow(1.0));
    } else {
        let groups = group_gallery_by_run(&gallery.items);
        page = page.child(
            col()
                .key("images-history-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(16.0)
                .padding(12.0)
                .scroll(ScrollSpec::default())
                .children(groups.iter().map(|group| run(h, group, gallery.items.len()))),
        );
    }
    if !folder.is_empty() {
        let trailing = if viewport.0 <= super::editor::COMPACT_WIDTH { 12.0 } else { 112.0 };
        page = page.child(saved_footer(h, format!("Saved to {folder}"), 12.0, trailing));
    }
    page
}

/// One run's images, with a Save All for them.
fn run<H: ImagesHost>(h: &H, group: &GalleryRunGroup<'_>, total: usize) -> El {
    let Look { p, t, .. } = h.images_look();
    let when = relative_time(group.created_at, h.images_now(), |at| date(h, at));
    let count = image_count_label(group.entries.len());
    let state = run_state_label(group.run_state);
    let parts = [when.as_str(), state, count.as_str()];
    let heading = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    let asset_ids: Vec<String> = group.entries.iter().map(|entry| entry.item.asset_id.clone()).collect();
    let save = small::<H>(format!("images-history-save-{}", group.run_id), "Save All…", Variant::Transparent, {
        move |ui, _| ui.save_all(asset_ids.clone())
    })
    .aria_label(format!("Save all {count} from this run…"))
    .finish(h);
    let mut images = grid().role("list").label("Images from this run");
    for entry in &group.entries {
        let key = format!("images-history-{}", entry.item.asset_id);
        let (asset_id, opener) = (entry.item.asset_id.clone(), key.clone());
        let thumb = Thumb {
            key,
            label: format!("Open image {} of {total}", entry.index + 1),
            alt: "",
            url: Some(entry.item.thumb_url.as_str()).filter(|url| !url.is_empty()),
            more: 0,
        };
        let thumb = thumb.build(h, move |ui, cx| ui.view_history(&asset_id, &opener, cx));
        images = images.child(el().role("listitem").child(thumb));
    }
    col()
        .key(format!("images-history-run-{}", group.run_id))
        .role("region")
        .label(format!("Run {heading}"))
        .w_full()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(secondary(heading, &p, &t).role("heading").level(3).truncate().grow(1.0).min_w(0.0))
                .child(save),
        )
        .child(images)
}
