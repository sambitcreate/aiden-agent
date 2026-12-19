//! The Images home (`images-home.tsx`).

use aiden_create_images::templates::ImageWorkflowTemplate;
use aiden_ui::components::button::{Button, Variant};
use aiden_ui::components::controls::option_key;
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, alert_dialog, dialog, dialog_footer,
};
use aiden_ui::components::text::empty_state;
use aiden_ui::pal::Tone;
use rune::{El, Tx, col, text};

use super::{Field, FieldKind, Finish as _, library, secondary, surface, tab_bar, workflow_grid};
use crate::core::run_view::delete_workflow_description;
use crate::host::{HomeView, ImagesHost, Look, act, on};
use crate::state::ImagesUi;
use crate::state::home::{Home, RENAME_INPUT_KEY};

pub const TABS_KEY: &str = "images-views";
pub const NEW_STARTER_KEY: &str = "images-new-starter";
pub const NEW_BLANK_KEY: &str = "images-new-blank";
pub const RENAME_KEY: &str = "images-rename";
pub const DELETE_KEY: &str = "images-delete";

fn starter<H: ImagesHost>(h: &H, key: &str) -> El {
    Button::new(key, "New from Starter")
        .variant(Variant::Accent)
        .on_press(on::<H>(|ui, _| ui.create_workflow(ImageWorkflowTemplate::Starter)))
        .finish(h)
}

pub fn view<H: ImagesHost>(h: &H, home: &Home) -> El {
    let Look { p, t, .. } = h.images_look();
    let blank = Button::new(NEW_BLANK_KEY, "New Blank Workflow")
        .variant(Variant::Muted)
        .on_press(on::<H>(|ui, _| ui.create_workflow(ImageWorkflowTemplate::Blank)))
        .finish(h);
    let (value, name) = match home.view {
        HomeView::Workflows => ("workflows", "Workflows"),
        HomeView::Images => ("images", "All Images"),
    };
    let views = tab_bar(
        h,
        TABS_KEY,
        "Images views",
        [("workflows", "Workflows", HomeView::Workflows), ("images", "All Images", HomeView::Images)],
        home.view,
        ImagesUi::change_view,
    );
    let mut body = col().w_full().h_full().min_h(0.0).child(views.px(16.0).pb(12.0).pt(4.0));
    if let Some(error) = &home.error {
        let status = p.status(Tone::Red);
        body = body.child(
            col()
                .key("images-home-error")
                .role("alert")
                .radius(aiden_theme::generated::RADII.card)
                .fill(status.surface)
                .padding(12.0)
                .mx(16.0)
                .mb(12.0)
                .child(text(error.clone()).font(t.small).color(status.ink).wrap()),
        );
    }
    let panel = match home.view {
        HomeView::Images => library::view(h, home),
        HomeView::Workflows if home.workflows.as_ref().is_some_and(Vec::is_empty) => empty_state(
            "No image workflows yet",
            Some("Start from the Starter template to turn a prompt into an image.".to_owned()),
            Some(starter(h, "images-empty-starter")),
            false,
            &p,
            &t,
        ),
        HomeView::Workflows => workflow_grid::view(h, home),
    };
    body = body.child(
        col()
            .key("images-home-panel")
            .role("tabpanel")
            .label(name)
            .labelled_by(option_key(TABS_KEY, value))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(panel),
    );
    surface(h, "Images", vec![blank, starter(h, NEW_STARTER_KEY)], body)
}

fn rename_text(ui: &mut ImagesUi) -> &mut rune::TextEdit {
    let ImagesUi { home, spare, .. } = ui;
    home.as_mut().and_then(|home| home.renaming.as_mut()).map_or(spare, |renaming| &mut renaming.title)
}

pub fn dialogs<H: ImagesHost>(h: &H, home: &Home) -> Vec<El> {
    let Look { p, t, m, viewport } = h.images_look();
    let mut out = Vec::new();
    if let Some(renaming) = home.renaming.as_ref().filter(|_| home.rename_dialog.open) {
        let state = &home.rename_dialog;
        let field = Field {
            key: RENAME_INPUT_KEY,
            label: "Workflow name",
            placeholder: "",
            kind: FieldKind::Line,
            edit: &renaming.title,
            icon: None,
        }
        .build(
            h,
            rename_text,
            |ui, _| ui.rename_edited(),
            |field| field.on_submit(|h: &mut H, tx: &mut Tx| act(h, tx, |ui, _| ui.confirm_rename())),
        );
        let footer = dialog_footer(
            DialogActions {
                key: RENAME_KEY,
                cancel_label: None,
                confirm_label: Some("Rename"),
                confirm_hidden: false,
                confirm_disabled: renaming.title.text.trim().is_empty(),
                confirm_destructive: false,
                on_cancel: Box::new(on::<H>(|ui, cx| ui.cancel_rename(cx))),
                on_confirm: Box::new(on::<H>(|ui, _| ui.confirm_rename())),
            },
            state,
            &p,
            &t,
        );
        let frame = DialogFrame {
            key: RENAME_KEY,
            title: "Rename workflow",
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        };
        out.push(dialog(frame, state, field, Some(footer), on::<H>(|ui, cx| ui.cancel_rename(cx)), &m, &p, &t));
    }
    if let Some(workflow) = home.deleting.as_ref().filter(|_| home.delete_dialog.open) {
        let footer = dialog_footer(
            DialogActions {
                key: DELETE_KEY,
                cancel_label: None,
                confirm_label: Some("Delete"),
                confirm_hidden: false,
                confirm_disabled: false,
                confirm_destructive: true,
                on_cancel: Box::new(on::<H>(|ui, cx| ui.cancel_delete(cx))),
                on_confirm: Box::new(on::<H>(|ui, _| ui.confirm_delete())),
            },
            &home.delete_dialog,
            &p,
            &t,
        );
        let description = delete_workflow_description(home.image_count(&workflow.id));
        let frame = AlertFrame {
            key: DELETE_KEY,
            title: &format!("Delete “{}”?", workflow.title),
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport,
        };
        let cancel = on::<H>(|ui, cx| ui.cancel_delete(cx));
        out.push(alert_dialog(frame, &home.delete_dialog, None, footer, cancel, &m, &p, &t));
    }
    out
}

/// The strip under a list of images that says where they are saved. Its end padding keeps it clear
/// of the app's floating Live control.
pub(crate) fn saved_footer<H: ImagesHost>(h: &H, text: String, leading: f32, trailing: f32) -> El {
    use aiden_icons::lucide;
    let Look { p, t, .. } = h.images_look();
    rune::row()
        .key("images-saved-footer")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .pt(8.0)
        .pb(8.0)
        .pl(leading)
        .pr(trailing)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.separator)
        .child(secondary(text, &p, &t).wrap().min_w(0.0))
        .child(
            super::small::<H>("images-show-folder", "Show Folder", Variant::Transparent, |ui, _| ui.reveal_folder())
                .icon(&lucide::FOLDER_OPEN)
                .finish(h),
        )
}
