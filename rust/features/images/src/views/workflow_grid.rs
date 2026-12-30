//! The Workflows view: a card per workflow with its newest image, image count and when it last made
//! one (`workflow-grid.tsx`).

use aiden_create_images::schema::WorkflowSummary;
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::FocusExt as _;
use aiden_ui::ShapeExt as _;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::menu_trigger;
use rune::{Cursor, El, ScrollSpec, SurfaceFit, col, el, icon, row, text};

use super::picture::{Frame, picture};
use super::{Finish as _, date, secondary};
use crate::core::gallery::{image_count_label, relative_time};
use crate::core::library::{WorkflowImageSummary, summarize_workflow_images};
use crate::host::{ImagesHost, Look, on};
use crate::state::gallery::GalleryStatus;
use crate::state::home::{Home, card_menu_key};
use crate::state::menu::MenuKind;

pub fn card_key(workflow_id: &str) -> String {
    format!("images-card-{workflow_id}")
}

/// The card's opening control, which its title names.
pub fn card_open_key(workflow_id: &str) -> String {
    format!("images-card-open-{workflow_id}")
}

pub fn view<H: ImagesHost>(h: &H, home: &Home) -> El {
    let summaries = summarize_workflow_images(&home.gallery.items);
    let ready = home.gallery.status == GalleryStatus::Ready;
    let cards =
        home.workflows.iter().flatten().map(|workflow| card(h, workflow, summaries.get(workflow.id.as_str()), ready));
    let list = el()
        .key("images-workflows")
        .role("list")
        .label("Image workflows")
        .w_full()
        .auto_fill_columns(200.0)
        .gap(12.0)
        .children(cards);
    col()
        .key("images-workflows-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .pb(16.0)
        .pt(4.0)
        .scroll(ScrollSpec::default())
        .child(list)
}

fn card<H: ImagesHost>(
    h: &H,
    workflow: &WorkflowSummary,
    summary: Option<&WorkflowImageSummary<'_>>,
    ready: bool,
) -> El {
    let Look { p, t, .. } = h.images_look();
    let meta = match summary {
        Some(summary) => {
            let when = relative_time(summary.latest.created_at, h.images_now(), |at| date(h, at));
            format!("{} · {when}", image_count_label(summary.count))
        }
        None if ready => "No images yet".to_owned(),
        None => String::new(),
    };
    let url = summary.map(|summary| summary.latest.thumb_url.as_str()).filter(|url| !url.is_empty());
    let media = el()
        .w_full()
        .aspect_ratio(4.0 / 3.0)
        .corners([RADII.card, RADII.card, 0.0, 0.0])
        .clip_corners([RADII.card, RADII.card, 0.0, 0.0])
        .fill(p.control)
        .items_center()
        .justify_center()
        .child(match url {
            Some(url) => picture(h, url, "", Frame { fit: SurfaceFit::Fill, radius: 0.0, mark: 24.0 }, &p)
                .key(format!("images-card-picture-{}", workflow.id))
                .w_full()
                .h_full(),
            None => icon(&lucide::IMAGE, 24.0).color(p.text3).a11y_hidden(),
        });
    let menu_key = card_menu_key(&workflow.id);
    let open = h.images().menu.as_ref().is_some_and(|menu| menu.trigger == menu_key);
    let (id, trigger) = (workflow.id.clone(), menu_key.clone());
    let more = Button::new(menu_key, "More actions")
        .aria_label(format!("More actions for {}", workflow.title))
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::ELLIPSIS)
        .icon_only()
        .on_press(on::<H>(move |ui, cx| {
            ui.open_menu(MenuKind::Card { workflow_id: id.clone() }, &trigger, None, cx);
        }))
        .finish(h);
    let meta_key = format!("images-card-meta-{}", workflow.id);
    let names = col()
        .grow(1.0)
        .min_w(0.0)
        .child(text(workflow.title.clone()).font(t.strong).color(p.text).truncate())
        // An empty line keeps the card's height while the gallery loads.
        .child(secondary(meta.clone(), &p, &t).key(meta_key).truncate().min_h(t.small.line_height));
    let id = workflow.id.clone();
    // The whole card opens the workflow; its name is the title alone.
    let mut opens = el()
        .key(card_open_key(&workflow.id))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .button_shape()
        .label(workflow.title.clone())
        .cursor(Cursor::Default)
        .focusable(true)
        .focus_default(&p)
        .press_on_return()
        .on_press(on::<H>(move |ui, _| ui.open_workflow(&id)));
    if !meta.is_empty() {
        opens = opens.description(meta);
    }
    col()
        .key(card_key(&workflow.id))
        .role("listitem")
        .radius(RADII.card)
        .fill(p.well)
        .hover_fill(p.list_hover)
        .child(media)
        .child(
            row().w_full().items_start().gap(4.0).px(12.0).pb(10.0).pt(8.0).child(names).child(el().size(28.0, 28.0)),
        )
        .child(opens)
        .child(el().pin(None, None, Some(12.0), Some(10.0)).child(menu_trigger(more, open)))
}
