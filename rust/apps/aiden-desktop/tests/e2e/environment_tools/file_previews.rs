//! port-of: renderer/components/files-panel.test.tsx
//!
//! The coloured view of a file, and Markdown as it reads, with quotes from it.

use std::fs;
use std::path::Path;

use aiden_desktop::environment_ui::files::markdown_preview::{
    FILE_QUOTE_KEY, FILE_QUOTE_TOOLBAR_KEY, MARKDOWN_MODE_KEY, MARKDOWN_PREVIEW_KEY,
};
use aiden_desktop::environment_ui::files::preview::FILE_PREVIEW_TOGGLE_KEY;
use aiden_desktop::environment_ui::{FILE_EDITOR_KEY, FILE_SAVE_KEY};
use aiden_e2e::{AppHarness, Options};

use super::files::{WORKSPACE, editor_text, launch, open, open_files};
use crate::composer_chips::{answered, chips, send_as};

const NOTES: &str = "# Retries\n\nUse **exponential** backoff.\n\nCap it at 30 seconds.\n";

fn opened(files: &[(&str, &str)], shown: &str) -> AppHarness {
    let mut app = launch(Options::default().with_workspace(WORKSPACE), |dir| {
        for (path, text) in files {
            fs::write(dir.join(path), text).expect("a file");
        }
    });
    open(&mut app, shown);
    app
}

fn drawn(app: &AppHarness, text: &str) -> [f32; 4] {
    let found =
        app.h.elements().into_iter().find(|e| {
            !e.inert && !e.exiting && e.path.contains(MARKDOWN_PREVIEW_KEY) && e.text.as_deref() == Some(text)
        });
    found.unwrap_or_else(|| panic!("{text:?} is drawn")).rect
}

/// Drags the pointer from the start of `from` to the end of `to`.
fn select(app: &mut AppHarness, from: &str, to: &str) {
    let ([x, y, _, h], [to_x, to_y, w, to_h]) = (drawn(app, from), drawn(app, to));
    let (start, end) = ((x + 1.0, y + h / 2.0), (to_x + w - 1.0, to_y + to_h / 2.0));
    app.h.rt.pointer_move(start.0, start.1);
    app.h.rt.pointer_down(start.0, start.1);
    app.h.rt.frame(0.0);
    app.h.rt.pointer_move(end.0, end.1);
    app.h.rt.frame(0.0);
    assert!(app.h.by_key(FILE_QUOTE_TOOLBAR_KEY).is_none(), "nothing shows during the drag");
    app.h.rt.pointer_up(end.0, end.1);
    app.pump();
}

fn quote_of(path: &str, text: &str) -> String {
    format!("<quoted-excerpts>\n<quote source=\"file\" path=\"{path}\">\n{text}\n</quote>\n</quoted-excerpts>")
}

/// ts: FilesPanel toggles read-only syntax-highlighted preview without losing editable textarea state
#[test]
fn the_coloured_preview_shows_the_draft_and_gives_the_editor_back() {
    let mut app = opened(&[("main.h", "int a = 1;\n"), ("b.zzz", "let b = 1;\n")], "main.h");
    app.h.focus(FILE_EDITOR_KEY);
    app.press("End");
    app.type_text(" // new");
    app.wait_until("Edited", |a| a.has_text("Edited"));
    let draft = editor_text(&app).to_owned();
    assert!(draft.contains("// new"));

    app.click_button("Preview syntax highlighting");
    app.wait_until("the colours", |a| a.state().environment_ui.files.code_preview.settled());
    app.pump();
    assert!(app.h.by_role("region", "Preview main.h").is_some());
    assert!(app.h.by_key(FILE_EDITOR_KEY).is_none(), "nothing to type in");
    assert!(app.has_text_containing("// new"), "the draft, not the saved file");
    assert!(app.h.by_key("environment-file-line-1").is_some(), "with its line numbers");
    app.type_text("x");
    assert_eq!(editor_text(&app), draft, "read only");

    // Another file opens in the editor; back here the draft and its undo are as they were.
    app.click_button("Edit file");
    assert_eq!((editor_text(&app), app.state().environment_ui.file_dirty), (draft.as_str(), true));
    app.h.focus(FILE_EDITOR_KEY);
    app.press(if cfg!(target_os = "macos") { "cmd+z" } else { "ctrl+z" });
    assert_ne!(editor_text(&app), draft, "undo still has the edit");
    app.press(if cfg!(target_os = "macos") { "cmd+shift+z" } else { "ctrl+shift+z" });
    assert_eq!(editor_text(&app), draft);
    app.click_key(FILE_PREVIEW_TOGGLE_KEY);
    app.click_key(FILE_SAVE_KEY);
    app.wait_until("the save", |a| !a.state().environment_ui.file_dirty);
    assert_eq!(fs::read_to_string(app.workspace_dir().join("main.h")).expect("main.h"), draft);
    open(&mut app, "b.zzz");
    assert!(app.h.by_key(FILE_EDITOR_KEY).is_some());
    app.click_button("Preview syntax highlighting");
    assert!(app.has_text_containing("let b = 1;"), "an unknown file is plain");
}

/// rust-only: a file of the same name in another workspace opens in the editor (`previewPath` is about one file)
#[test]
fn the_coloured_preview_stays_with_its_workspace() {
    let mut app = AppHarness::launch(Options::default().with_workspace("First").with_workspace("Second"));
    let second = format!("{}-2", aiden_e2e::E2E_WORKSPACE_ID);
    let folder = app.with_app(|s| s.workspaces.iter().find(|w| w.id == second).and_then(|w| w.folder_path.clone()));
    fs::write(app.workspace_dir().join("main.rs"), "fn first() {}\n").expect("a file");
    fs::write(Path::new(&folder.expect("a folder")).join("main.rs"), "fn second() {}\n").expect("a file");
    app.finish_lm_studio_onboarding();
    app.with_app(|s| s.enter_workspace(aiden_e2e::E2E_WORKSPACE_ID));
    open_files(&mut app);
    open(&mut app, "main.rs");
    app.click_button("Preview syntax highlighting");
    assert!(app.h.by_key(FILE_EDITOR_KEY).is_none());

    app.with_app(|s| s.enter_workspace(&second));
    open_files(&mut app);
    open(&mut app, "main.rs");
    assert_eq!(editor_text(&app), "fn second() {}\n");
    assert!(app.h.by_key(FILE_EDITOR_KEY).is_some(), "the editor");
}

/// rust-only: a file of the size limit opens without holding the window
#[test]
fn a_file_at_the_size_limit_is_drawn_a_screen_at_a_time() {
    let line = "let name = \"some text to read\";\n";
    let long = line.repeat(1_490_000 / line.len());
    let mut app = opened(&[("long.rs", &long)], "long.rs");
    app.click_button("Preview syntax highlighting");
    app.pump();
    assert!(!app.state().environment_ui.files.code_preview.settled(), "it is read in many steps");
    let blocks = || {
        let is_block = |key: &String| key.contains("environment-file-preview-block-");
        app.h.elements().into_iter().filter(|e| e.key.as_ref().is_some_and(is_block)).count()
    };
    assert!((1..10).contains(&blocks()), "{} blocks", blocks());
}

/// rust-only: v0.75.0 composer-quotes.test.tsx, the Files cases: the Preview/Edit switch, and a selection made before
/// the button was ready (SelectionQuoteToolbar)
#[test]
fn an_unsaved_markdown_file_is_read_and_quoted() {
    let mut app = opened(&[("notes.md", NOTES), ("other.md", "# Other\n"), ("a.ts", "let a = 1;\n")], "notes.md");
    let chat = answered(&mut app, "Read the notes");
    open_files(&mut app);
    app.fill(FILE_EDITOR_KEY, &NOTES.replace("30", "45"));
    app.wait_until("Edited", |a| a.has_text("Edited"));
    assert!(app.h.by_role("radiogroup", "Markdown view mode").is_some());
    app.h.click(&format!("{MARKDOWN_MODE_KEY}-preview"));
    app.pump();
    assert!(app.has_text("Cap it at 45 seconds."), "the draft, not the saved file");
    for hidden in ["Comment on selection", "Preview syntax highlighting", "Wrap long lines"] {
        assert!(app.role("button", hidden).is_none(), "{hidden}");
    }

    select(&mut app, "Cap it at 45 seconds.", "Cap it at 45 seconds.");
    let button = app.h.by_key(FILE_QUOTE_TOOLBAR_KEY).expect("the Quote button").info.rect;
    let line = drawn(&app, "Cap it at 45 seconds.");
    assert!(button[1] + button[3] <= line[1], "over the line: {button:?} {line:?}");
    // Escape takes the button, not the panel; another selection brings it back.
    app.press("Escape");
    app.pump();
    assert!(app.state().environment_ui.tools_open, "Escape closed the panel");
    assert!(app.h.by_key(FILE_QUOTE_TOOLBAR_KEY).is_none(), "{:?}", app.h.focused());
    select(&mut app, "Retries", "Cap it at 45 seconds.");
    let button = app.h.by_key(FILE_QUOTE_TOOLBAR_KEY).expect("the Quote button").info.rect;
    assert!(button[1] >= line[1] + line[3], "under a longer selection");
    app.click_key(FILE_QUOTE_KEY);
    assert_eq!(chips(&app), (0, 1));
    assert!(app.h.by_key(FILE_QUOTE_TOOLBAR_KEY).is_none());
    let text = app.state().composer.chips.quotes[0].text.clone();
    assert!(text.starts_with("Retries") && text.ends_with("Cap it at 45 seconds."), "{text:?}");
    send_as(&mut app, &chat, &quote_of("notes.md", &text));

    // The mode stays for the next Markdown file, and only for Markdown.
    let saved = NOTES.replace("30", "45");
    app.h.click(&format!("{MARKDOWN_MODE_KEY}-edit"));
    app.pump();
    assert_eq!(editor_text(&app), saved);
    app.click_key(FILE_SAVE_KEY);
    app.wait_until("the save", |a| !a.state().environment_ui.file_dirty);
    app.h.click(&format!("{MARKDOWN_MODE_KEY}-preview"));
    app.pump();
    open(&mut app, "other.md");
    assert!(app.h.by_key(MARKDOWN_PREVIEW_KEY).is_some());
    open(&mut app, "a.ts");
    assert!(app.h.by_key(FILE_EDITOR_KEY).is_some());
}

/// rust-only: Copy and Quote in the menu of the selected text
#[test]
fn the_menu_of_selected_text_has_copy_and_quote() {
    let mut app = opened(&[("notes.md", NOTES)], "notes.md");
    app.h.rt.set_in_window_popup_menus(true);
    app.h.rt.set_on_popup_menu(Some(aiden_desktop::on_popup_menu));
    app.h.click(&format!("{MARKDOWN_MODE_KEY}-preview"));
    app.pump();
    select(&mut app, "Cap it at 30 seconds.", "Cap it at 30 seconds.");
    let [x, y, _, h] = drawn(&app, "Cap it at 30 seconds.");
    app.h.rt.secondary_down(x + 20.0, y + h / 2.0);
    app.h.rt.secondary_up(x + 20.0, y + h / 2.0);
    app.pump();
    assert!(app.role("menuitem", "Copy").is_some());
    app.click_role("menuitem", "Quote");
    app.pump();
    assert_eq!(app.state().composer.chips.quotes[0].text, "Cap it at 30 seconds.");
}

/// Files with a comment, the coloured preview and a Markdown document, light and dark.
#[test]
fn file_view_snapshots_for_visual_review() {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    fs::create_dir_all(&dir).expect("the pictures' folder");
    let code = "// Limits of the retries.\nexport const MAX = 10;\n\nexport function wait(attempt: number): number {\n  \
        return Math.min(2 ** attempt * 100, 30_000);\n}\n";
    let mut app = opened(&[("retry.ts", code), ("notes.md", NOTES)], "retry.ts");
    let snap = |app: &mut AppHarness, name: &str| {
        for theme in [aiden_theme::AppearanceMode::Light, aiden_theme::AppearanceMode::Dark] {
            crate::git_review::set_theme(app, theme);
            for _ in 0..60 {
                app.pump();
            }
            drop(app.h.snap_to(Path::new(&dir).join(format!("files-{name}-{theme:?}.png").to_lowercase())));
        }
    };
    app.click_key("environment-file-line-2");
    app.click_key("environment-file-comment-add");
    app.click_key("environment-file-line-4");
    app.type_text("Add jitter");
    snap(&mut app, "comment");
    app.click_button("Preview syntax highlighting");
    snap(&mut app, "colours");
    app.click_key("environment-file-comment-cancel");
    open(&mut app, "notes.md");
    app.h.click(&format!("{MARKDOWN_MODE_KEY}-preview"));
    app.pump();
    select(&mut app, "Cap it at 30 seconds.", "Cap it at 30 seconds.");
    snap(&mut app, "markdown");
    app.resize((900.0, 800.0));
    snap(&mut app, "narrow-markdown");
    open(&mut app, "retry.ts");
    snap(&mut app, "narrow-code");
}
