//! The Files editor (`FilesEditorPane`, `files-panel.tsx`): the open file's header, a failed save or
//! open, and its text beside the line numbers.

use aiden_icons::lucide;
use aiden_keymap::CommandId;
use aiden_keymap::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::empty_state;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{Color, El, ScrollSpec, Tx, col, el, icon, row, text, text_input};

use super::open::GIT_BUSY_REASON;
use super::tree::{PANE_HEADER_HEIGHT, centered, rule};
use crate::app::App;
use crate::environment_ui::{
    EnvironmentUi, FILE_BACK_KEY, FILE_EDITOR_KEY, FILE_OPEN_IN_BROWSER_KEY, FILE_SAVE_KEY, FILE_WRAP_KEY,
    FileSaveError,
};

pub(in crate::environment_ui) fn editor_pane(s: &App, compact: bool, reduced: bool, p: &Pal, t: &Type) -> El {
    let ui = &s.environment_ui;
    let pane = col()
        .key("environment-files-editor-pane")
        .role("region")
        .label("File editor")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .fill(p.background);
    let Some(path) = &ui.open_file else {
        return pane.child(centered(empty_state(
            "Choose a file",
            Some(
                "Select a UTF-8 text file to open the full editor. Saves are version-checked against the file on disk."
                    .to_owned(),
            ),
            None,
            false,
            p,
            t,
        )));
    };
    let pane = pane.child(editor_header(s, path, compact, reduced, p, t)).child(rule(p));
    if let Some(error) = &ui.file_load_error {
        return pane.child(open_error(s, error, path, reduced, p, t));
    }
    pane.children(ui.file_save_error.as_ref().map(|error| save_error(error, ui.git_busy, reduced, p, t)))
        .child(file_text(s, path, p, t))
}

/// `shrink-0 h-10`: Back in a narrow panel, the path and its state, then what can be done with it.
fn editor_header(s: &App, path: &str, compact: bool, reduced: bool, p: &Pal, t: &Type) -> El {
    let ui = &s.environment_ui;
    let icon_button = |key: &str, label: &str, glyph| {
        Button::<App>::new(key, label)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(glyph)
            .icon_only()
            .reduced(reduced)
    };
    let back = compact.then(|| {
        icon_button(FILE_BACK_KEY, "Back to files", &lucide::CHEVRON_LEFT)
            .disabled(ui.git_busy)
            .on_press(|s: &mut App, tx| s.back_to_files(tx))
            .build(p, t)
            .help("Back to files")
    });
    let lower = path.to_ascii_lowercase();
    let open_in_browser = [".htm", ".html", ".pdf"].iter().any(|ext| lower.ends_with(ext)).then(|| {
        let path = path.to_owned();
        icon_button(FILE_OPEN_IN_BROWSER_KEY, "Open in Browser", &lucide::GLOBE)
            .disabled(ui.git_busy)
            .on_press(move |s: &mut App, tx| open_saved_file_in_browser(s, &path, tx))
            .build(p, t)
            .help(if ui.file_dirty { "Open the saved file in Browser" } else { "Open in Browser" })
    });
    let wrap_label = if ui.files.wrap { "Turn off line wrapping" } else { "Wrap long lines" };
    let wrap = icon_button(FILE_WRAP_KEY, wrap_label, &lucide::WRAP_TEXT)
        .pressed(ui.files.wrap)
        .on_press(|s: &mut App, _| s.environment_ui.files.wrap ^= true)
        .build(p, t)
        .help(wrap_label);
    let save = Button::<App>::new(FILE_SAVE_KEY, "Save")
        .size(Size::Small)
        .icon(&lucide::SAVE)
        .reduced(reduced)
        .disabled(!ui.file_dirty || ui.file_load_error.is_some() || ui.git_busy)
        .on_press(|s: &mut App, _| s.save_open_workspace_file())
        .build(p, t)
        .help(save_help(s));
    let status = editor_status(s);
    row()
        .w_full()
        .h(PANE_HEADER_HEIGHT)
        .items_center()
        .gap(6.0)
        .px(8.0)
        .children(back)
        .child(icon(&lucide::FILE_CODE_2, 14.0).color(p.text3).a11y_hidden())
        .child(
            text(path.to_owned())
                .key("environment-file-path")
                .font(t.small_strong)
                .color(p.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(path.to_owned()),
        )
        .child(
            text(status)
                .key("environment-file-status")
                .role("status")
                .font(t.small)
                .color(editor_status_ink(ui, p))
                .nowrap(),
        )
        .children(open_in_browser)
        .child(wrap)
        .child(save)
}

fn save_help(s: &App) -> String {
    if s.environment_ui.git_busy {
        return GIT_BUSY_REASON.to_owned();
    }
    let keys = pretty_accelerator_for_platform(
        s.bindings().get(CommandId::FileSave),
        KeyboardPlatform::from_host(s.env.platform),
    );
    if keys.is_empty() { "Save file".to_owned() } else { format!("Save file ({keys})") }
}

/// The header's status line. A write finishes before the next frame, so there is no "Saving…".
fn editor_status(s: &App) -> &'static str {
    let ui = &s.environment_ui;
    if ui.git_busy {
        "Git operation…"
    } else if ui.file_save_error.is_some() {
        "Save failed"
    } else if ui.file_dirty {
        "Edited"
    } else if ui.file_saved_notice {
        "Saved"
    } else {
        ""
    }
}

/// `color={saveError ? "red" : dirty ? "secondary" : "tertiary"}`.
fn editor_status_ink(ui: &EnvironmentUi, p: &Pal) -> Color {
    if ui.file_save_error.is_some() {
        p.status(Tone::Red).ink
    } else if ui.file_dirty {
        p.text2
    } else {
        p.text3
    }
}

/// `openInBrowser`: the saved file of an HTML or PDF, in the workspace's own browser.
fn open_saved_file_in_browser(s: &mut App, path: &str, tx: &mut Tx) {
    let workspace = s.active_browser_workspace_id();
    let chat = s.active_browser_chat_id();
    if let Err(error) = s.preview_workspace_file(&workspace, path, chat.as_deref(), tx) {
        let message = if error.is_empty() { "Could not open this file in Browser.".to_owned() } else { error };
        s.toast_error_now(&message, None);
    }
}

/// The failed save: Retry, or for a file that changed on disk Reload, which asks before it drops
/// the edits.
fn save_error(error: &FileSaveError, blocked: bool, reduced: bool, p: &Pal, t: &Type) -> El {
    let button = |key: &str, label: &str| {
        Button::<App>::new(key, label)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(reduced)
            .disabled(blocked)
    };
    let action = if error.changed_on_disk {
        button("env-file-reload", "Reload").on_press(|s: &mut App, tx| s.ask_to_reload("env-file-reload", tx))
    } else {
        button("env-file-save-retry", "Retry").on_press(|s: &mut App, _| s.save_open_workspace_file())
    };
    let red = p.status(Tone::Red);
    row()
        .key("env-file-save-error")
        .role("alert")
        .label(error.message.clone())
        .w_full()
        .items_start()
        .gap(8.0)
        .px(12.0)
        .py(8.0)
        .fill(red.surface)
        .child(icon(&lucide::CIRCLE_ALERT, 14.0).color(red.ink).mt(2.0).a11y_hidden())
        .child(text(error.message.clone()).font(t.small).color(red.ink).wrap().selectable(true).grow(1.0).min_w(0.0))
        .child(action.build(p, t))
}

/// A file that would not open, and whether trying again can help (`workspaceFileOpenErrorPresentation`).
fn open_error(s: &App, error: &str, path: &str, reduced: bool, p: &Pal, t: &Type) -> El {
    let presentation = aiden_feature_bots::bot_panel::workspace_file_open_error_presentation(error);
    let line = |content: String, ink| {
        text(content).font(t.small).color(ink).wrap().max_w(384.0).align(rune::Align::Center).mt(4.0)
    };
    let words = col()
        .items_center()
        .child(text("File unavailable").font(t.strong).color(p.text))
        .child(line(error.to_owned(), p.text2).key("env-file-open-error").selectable(true))
        .children(presentation.guidance.map(|guidance| line(guidance.to_owned(), p.text3)));
    let retry = presentation.retryable.then(|| {
        let path = path.to_owned();
        Button::<App>::new("env-file-retry", "Try again")
            .size(Size::Small)
            .reduced(reduced)
            .disabled(s.environment_ui.git_busy)
            .on_press(move |s: &mut App, tx| s.load_workspace_file(&path, tx))
            .build(p, t)
    });
    centered(
        col()
            .items_center()
            .gap(12.0)
            .px(24.0)
            .child(icon(&lucide::CIRCLE_ALERT, 20.0).color(p.text3).a11y_hidden())
            .child(words)
            .children(retry),
    )
}

/// The file's text. Long lines run on beside the line numbers, or wrap and lose the numbers.
fn file_text(s: &App, path: &str, p: &Pal, t: &Type) -> El {
    let ui = &s.environment_ui;
    let mut editor = text_input(&ui.file_editor, t.code)
        .key(FILE_EDITOR_KEY)
        .role("textbox")
        .label(format!("Edit {path}"))
        .no_focus_ring()
        .return_inserts_newline(true)
        .spellcheck(false)
        .read_only(ui.git_busy)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .w_full()
        .padding(12.0)
        .on_edit(|s: &mut App| &mut s.environment_ui.file_editor)
        .on_input_change(|s: &mut App, _tx: &mut Tx| s.file_edited());
    let mut lines = row().w_full().min_h_frac(1.0).items_stretch();
    if ui.files.wrap {
        editor = editor.wrap().grow(1.0).min_w(0.0);
        lines = lines.child(editor);
    } else {
        let gutter =
            text(ui.files.gutter.text()).by_line().font(t.code).color(p.text3).align(rune::Align::End).nowrap();
        lines = lines
            .child(
                col()
                    .key("environment-file-gutter")
                    .a11y_hidden()
                    .min_w(40.0)
                    .shrink_by(0.0)
                    .px(8.0)
                    .py(12.0)
                    .fill(p.well)
                    .child(gutter.w_full()),
            )
            .child(el().w(1.0).fill(p.separator))
            .child(
                col()
                    .key("environment-file-columns")
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .scroll_x()
                    .child(editor.nowrap().grow(1.0)),
            );
    }
    col()
        .key("environment-file-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(lines)
}
