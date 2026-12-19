//! One workflow: its canvas, what is wrong with it, and its run and history
//! (`workflow-editor.tsx`, `side-panel.tsx`, `leave-guard.tsx`).

use aiden_create_images::schema::{IMAGE_NODE_TYPES, WorkflowDocV1};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::option_key;
use aiden_ui::components::overlay::{AlertFrame, DialogActions, DialogLayer, DialogState, alert_dialog, dialog_footer};
use aiden_ui::components::text::empty_state;
use aiden_ui::pal::{Pal, Tone};
use rune::{El, ScrollSpec, Tx, col, el, row, text};

use super::canvas::toolbar;
use super::{Finish as _, canvas, history, run_panel, secondary, small, surface, tab_bar};
use crate::host::{Ctx, ImagesHost, Look, on};
use crate::state::ImagesUi;
use crate::state::canvas::node_type_title;
use crate::state::editor::{Editor, EditorStatus, RUN_KEY, SaveState, SideTab};

/// The window width up to which the editor's panels give way.
pub(crate) const COMPACT_WIDTH: f32 = 720.0;
const SIDE_TABS_KEY: &str = "images-side";
const DISCARD_KEY: &str = "images-discard";
const RELOAD_KEY: &str = "images-reload";
const LEAVE_KEY: &str = "images-leave";

pub fn view<H: ImagesHost>(h: &H, editor: &Editor) -> El {
    let Look { p, t, viewport, .. } = h.images_look();
    let doc = match (&editor.status, editor.doc()) {
        (EditorStatus::Error(message), _) => {
            let back = Button::<H>::new("images-back", "Back to Images")
                .on_press(on(|ui: &mut ImagesUi, _: &mut Ctx<'_>| ui.back_to_images()))
                .finish(h);
            let message = Some(message.clone()).filter(|message| !message.is_empty());
            let failed = empty_state("This workflow could not be opened", message, Some(back), false, &p, &t);
            return surface(h, "Images", Vec::new(), col().child(failed.role("alert")));
        }
        (EditorStatus::Ready, Some(doc)) => doc,
        _ => {
            let opening = empty_state("Opening workflow…", None, None, true, &p, &t);
            return surface(h, "Images", Vec::new(), col().child(opening));
        }
    };
    let mut stage =
        el().key("images-stage").grow(1.0).min_w(0.0).h_full().child(canvas::view(h, editor, doc)).child(add_nodes(h));
    stage = stage.children(problems(h, editor));
    let width = if viewport.0 <= COMPACT_WIDTH { 220.0 } else { 300.0 };
    let body = row().w_full().h_full().min_h(0.0).items_stretch().child(stage).child(side_panel(h, editor).w(width));
    surface(h, &doc.title, actions(h, editor), body)
}

fn actions<H: ImagesHost>(h: &H, editor: &Editor) -> Vec<El> {
    let Look { p, t, .. } = h.images_look();
    let step = |key: &str, label: &str, glyph, enabled: bool, change: fn(&mut Editor)| {
        Button::<H>::new(key, label)
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon_only()
            .icon(glyph)
            .disabled(!enabled)
            .on_press(on(move |ui: &mut ImagesUi, _| ui.edit(change)))
            .finish(h)
    };
    let running = editor.running();
    // One button runs and stops, so focus stays on it when a run starts or ends.
    let run = Button::<H>::new(RUN_KEY, if running { "Stop" } else { "Run All" })
        .variant(if running { Variant::Muted } else { Variant::Accent })
        .disabled(!running && editor.busy)
        .on_press(on(|ui: &mut ImagesUi, _| ui.run_or_stop()))
        .finish(h);
    vec![
        secondary(editor.save_state().label(), &p, &t).key("images-save-state").nowrap(),
        step("images-undo", "Undo", &lucide::UNDO_2, editor.can_undo(), Editor::undo),
        step("images-redo", "Redo", &lucide::REDO_2, editor.can_redo(), Editor::redo),
        run,
    ]
}

fn add_nodes<H: ImagesHost>(h: &H) -> El {
    let Look { p, .. } = h.images_look();
    let mut bar = toolbar(row().key("images-add-node").flex_wrap().gap(2.0), "Add node", &p);
    for node_type in IMAGE_NODE_TYPES {
        let title = node_type_title(node_type);
        let key = format!("images-add-{}", title.to_lowercase().replace(' ', "-"));
        let add = small::<H>(key, title, Variant::Bar, move |ui, _| ui.add_node(node_type));
        bar = bar.child(add.icon(&lucide::PLUS).finish(h));
    }
    row().pin(Some(12.0), Some(8.0), Some(12.0), None).justify_center().child(bar)
}

/// Everything that needs the person, in one alert over the canvas.
fn problems<H: ImagesHost>(h: &H, editor: &Editor) -> Option<El> {
    let Look { p, t, .. } = h.images_look();
    let notices = editor.notices();
    let state = editor.save_state();
    let save_error = editor.shown_save_error().filter(|_| state == SaveState::Error);
    let (conflict, deleted) = (state == SaveState::Conflict, state == SaveState::Deleted);
    if notices.is_empty() && save_error.is_none() && !conflict && !deleted {
        return None;
    }
    let status = p.status(Tone::Red);
    let line = |words: String| text(words).font(t.regular).color(status.ink).wrap().w_full();
    let buttons = || row().flex_wrap().gap(4.0);
    let mut alert = col().role("alert").w_full().radius(RADII.card).fill(status.surface).padding(12.0).gap(4.0);
    for notice in &notices {
        alert = alert.child(line(notice.text.clone()).key(format!("images-notice-{}", notice.key)));
    }
    if let Some(error) = save_error {
        alert = alert.child(line(format!("Aiden could not save your latest changes. {error}")));
    }
    if !notices.is_empty() || save_error.is_some() {
        let mut choices = buttons();
        if save_error.is_some() {
            let retry = small::<H>("images-save-retry", "Retry", Variant::Muted, |ui, _| ui.retry_save());
            choices = choices.child(retry.finish(h));
        }
        let dismiss = small::<H>("images-notices-dismiss", "Dismiss", Variant::Transparent, |ui, _| {
            ui.edit(Editor::dismiss_notices);
        });
        alert = alert.child(choices.child(dismiss.finish(h)));
    }
    if conflict {
        let keep = small::<H>("images-keep-mine", "Keep My Version", Variant::Muted, |ui, _| ui.keep_mine());
        let discard = small::<H>(DISCARD_KEY, "Discard and Reload…", Variant::Transparent, |ui, cx| {
            ui.ask_reload(DISCARD_KEY, cx);
        });
        let words = "This workflow changed somewhere else. Keep your version, or discard your changes and reload.";
        alert = alert.child(line(words.to_owned())).child(
            buttons()
                .child(keep.disabled(editor.resolving).finish(h))
                .child(discard.disabled(editor.resolving).finish(h)),
        );
    }
    if deleted {
        let back = small::<H>("images-deleted-back", "Back to Images", Variant::Muted, |ui, _| ui.back_to_images());
        alert = alert
            .child(line("This workflow was deleted, so your changes cannot be saved.".to_owned()))
            .child(buttons().child(back.finish(h)));
    }
    let mut shell = el()
        .key("images-problems")
        .pin(Some(56.0), None, None, Some(12.0))
        .max_w(448.0)
        .radius(RADII.card)
        .fill(p.popover)
        .child(alert);
    for shadow in Pal::shadows(p.elevation.popover) {
        shell = shell.box_shadow(shadow);
    }
    Some(shell)
}

/// The right column: the current run, or every image this workflow has made.
fn side_panel<H: ImagesHost>(h: &H, editor: &Editor) -> El {
    let Look { p, .. } = h.images_look();
    let tabs = tab_bar(
        h,
        SIDE_TABS_KEY,
        "Run and history",
        [("run", "Run", SideTab::Run), ("history", "History", SideTab::History)],
        editor.side_tab,
        |ui, tab| ui.edit(|editor| editor.side_tab = tab),
    );
    let panel = col().role("tabpanel").w_full().grow(1.0).min_h(0.0);
    let panel = match editor.side_tab {
        SideTab::Run => panel
            .key("images-side-run")
            .label("Run")
            .labelled_by(option_key(SIDE_TABS_KEY, "run"))
            .scroll(ScrollSpec::default())
            .child(run_panel::view(h, editor)),
        SideTab::History => panel
            .key("images-side-history")
            .label("History")
            .labelled_by(option_key(SIDE_TABS_KEY, "history"))
            .child(history::view(h, editor)),
    };
    col()
        .key("images-side-panel")
        .h_full()
        .min_h(0.0)
        .fill(p.popover)
        .border_sides([0.0, 0.0, 0.0, 1.0], p.separator)
        .child(row().px(12.0).pt(12.0).child(tabs))
        .child(panel)
}

struct Alert {
    key: &'static str,
    title: &'static str,
    description: String,
    confirm: &'static str,
    cancel: fn(&mut ImagesUi, &mut Ctx<'_>),
    go: fn(&mut ImagesUi, &mut Ctx<'_>),
}

fn alert<H: ImagesHost>(h: &H, state: &DialogState, alert: &Alert) -> El {
    let Look { p, t, m, viewport } = h.images_look();
    let footer = dialog_footer(
        DialogActions {
            key: alert.key,
            cancel_label: None,
            confirm_label: Some(alert.confirm),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(on::<H>(alert.cancel)),
            on_confirm: Box::new(on::<H>(alert.go)) as Box<dyn Fn(&mut H, &mut Tx)>,
        },
        state,
        &p,
        &t,
    );
    let frame = AlertFrame {
        key: alert.key,
        title: alert.title,
        description: Some(&alert.description),
        layer: DialogLayer::Modal,
        viewport,
    };
    alert_dialog(frame, state, None, footer, on::<H>(alert.cancel), &m, &p, &t)
}

pub fn dialogs<H: ImagesHost>(h: &H, editor: &Editor) -> Vec<El> {
    let title = editor.doc().map_or("", |doc: &WorkflowDocV1| doc.title.as_str());
    let mut out = Vec::new();
    if editor.reload_dialog.open {
        let reload = Alert {
            key: RELOAD_KEY,
            title: "Discard your changes?",
            description: format!("Your unsaved changes to “{title}” are lost, and the version saved elsewhere opens."),
            confirm: "Discard and Reload",
            cancel: ImagesUi::cancel_reload,
            go: ImagesUi::discard_and_reload,
        };
        out.push(alert(h, &editor.reload_dialog, &reload));
    }
    if editor.leave_dialog.open {
        let leave = Alert {
            key: LEAVE_KEY,
            title: "Leave without saving?",
            description: format!("Changes to “{title}” could not be saved. If you leave now, they are discarded."),
            confirm: "Discard Changes",
            cancel: ImagesUi::cancel_leave,
            go: ImagesUi::discard_and_leave,
        };
        out.push(alert(h, &editor.leave_dialog, &leave));
    }
    out
}
