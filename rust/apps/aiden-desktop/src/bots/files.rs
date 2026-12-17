//! The Files tab of a Bot's panel: what is in the Bot's own folder, and one file at a time.
//!
//! Every path goes through the same confined readers as the `bots:files:*` handlers, off the UI
//! thread. Nothing here writes, and a file is shown in Finder, never opened.

use std::sync::Arc;

use aiden_bot_handlers::bot_files::{BOT_FILES_REVEAL_CHANNEL, read_bot_folder_image};
use aiden_feature_bots::bot_panel::{
    BotLibraryPreviewMode, format_file_size, library_file_preview_mode, library_unavailable_preview_message,
};
use aiden_remote_host::workspace_files::{
    WorkspaceFileEntry, WorkspaceFileKind, list_workspace_files, read_workspace_file,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, col, el, row, text};
use serde_json::json;

use super::DesktopBots;
use super::live::BotUiOutcome;
use crate::app::App;

/// The most files listed, newest first.
const MOST_FILES: usize = 200;
/// The most lines of a text file drawn here.
const MOST_LINES: usize = 1_000;

/// What the Bot's folder holds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BotFolder {
    /// Files only, newest first.
    pub files: Vec<WorkspaceFileEntry>,
    /// More files exist than are listed.
    pub more: bool,
}

/// One file as read from the folder.
#[derive(Debug, Clone, PartialEq)]
pub enum BotFileBody {
    Text(String),
    Image(Vec<u8>),
    /// Why the file has no preview.
    None(String),
}

/// What a background read brought.
#[derive(Debug, Clone)]
pub enum BotFilesRead {
    Folder(Result<BotFolder, String>),
    File { path: String, result: Result<BotFileBody, String> },
    Shown(Result<(), String>),
}

enum OpenBody {
    Loading,
    Text { lines: String, cut: bool },
    Image(rune::Image),
    Note(String),
    Failed(String),
}

/// The tab's state for the open Bot.
#[derive(Default)]
pub struct BotFilesPanel {
    bot_id: String,
    folder: Option<Result<BotFolder, String>>,
    open: Option<(String, OpenBody)>,
    error: Option<String>,
}

impl BotFilesPanel {
    /// The file on screen.
    pub fn open_path(&self) -> Option<&str> {
        self.open.as_ref().map(|(path, _)| path.as_str())
    }
}

impl DesktopBots {
    fn read_files_async(
        self: &Arc<Self>,
        bot_id: &str,
        read: impl FnOnce(&std::path::Path) -> BotFilesRead + Send + 'static,
        failed: impl FnOnce(String) -> BotFilesRead + Send + 'static,
    ) {
        let workspace = Arc::clone(&self.runtime.managed_workspace);
        let bot_id = bot_id.to_owned();
        self.spawn(async move {
            let bot = bot_id.clone();
            let read = tokio::task::spawn_blocking(move || match workspace.resolve(&bot) {
                Ok(home) => read(std::path::Path::new(&home.home_path)),
                Err(error) => failed(error.to_string()),
            })
            .await
            .unwrap_or_else(|error| BotFilesRead::Shown(Err(error.to_string())));
            BotUiOutcome::Files { bot_id, read }
        });
    }
}

fn read_folder(home: &std::path::Path) -> Result<BotFolder, String> {
    let index = list_workspace_files(home).map_err(|error| error.message)?;
    let mut files: Vec<WorkspaceFileEntry> =
        index.entries.into_iter().filter(|entry| entry.kind == WorkspaceFileKind::File).collect();
    files.sort_by(|a, b| {
        let at = |entry: &WorkspaceFileEntry| entry.modified_at.unwrap_or(0.0);
        at(b).total_cmp(&at(a)).then_with(|| a.path.cmp(&b.path))
    });
    let more = index.truncated || files.len() > MOST_FILES;
    files.truncate(MOST_FILES);
    Ok(BotFolder { files, more })
}

fn read_file(home: &std::path::Path, path: &str) -> Result<BotFileBody, String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    match library_file_preview_mode(name) {
        BotLibraryPreviewMode::Unavailable => Ok(BotFileBody::None(library_unavailable_preview_message(name))),
        BotLibraryPreviewMode::Image => read_bot_folder_image(home, path).map(|image| BotFileBody::Image(image.data)),
        _ => read_workspace_file(home, path, None, None)
            .map(|document| BotFileBody::Text(document.content))
            .map_err(|error| error.message),
    }
}

/// Reads the folder, and the file on screen, again.
pub(super) fn load(app: &mut App) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let panel = &mut app.bots_ui.files;
    if panel.bot_id != bot_id {
        *panel = BotFilesPanel { bot_id: bot_id.clone(), ..BotFilesPanel::default() };
    }
    let open = panel.open_path().map(str::to_owned);
    app.services.bots.read_files_async(
        &bot_id,
        |home| BotFilesRead::Folder(read_folder(home)),
        |error| BotFilesRead::Folder(Err(error)),
    );
    if let Some(path) = open {
        read_one(app, &bot_id, path);
    }
}

fn read_one(app: &App, bot_id: &str, path: String) {
    let asked = path.clone();
    app.services.bots.read_files_async(
        bot_id,
        move |home| BotFilesRead::File { result: read_file(home, &path), path },
        move |error| BotFilesRead::File { path: asked, result: Err(error) },
    );
}

/// Shows one file of the open Bot.
pub(super) fn open_file(app: &mut App, path: &str) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let panel = &mut app.bots_ui.files;
    if panel.bot_id != bot_id {
        *panel = BotFilesPanel { bot_id: bot_id.clone(), ..BotFilesPanel::default() };
    }
    panel.error = None;
    panel.open = Some((path.to_owned(), OpenBody::Loading));
    read_one(app, &bot_id, path.to_owned());
}

fn show_in_folder(app: &App, path: String) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let bots = Arc::clone(&app.services.bots);
    app.services.bots.spawn(async move {
        let result = bots.call(BOT_FILES_REVEAL_CHANNEL, json!({ "botId": bot_id, "path": path })).await;
        BotUiOutcome::Files { bot_id, read: BotFilesRead::Shown(result.map(|_| ())) }
    });
}

/// A read arrived; one for another Bot or another file is dropped.
pub(super) fn land(app: &mut App, bot_id: &str, read: BotFilesRead) {
    if app.bots_ui.files.bot_id != bot_id {
        return;
    }
    match read {
        BotFilesRead::Folder(folder) => app.bots_ui.files.folder = Some(folder),
        BotFilesRead::Shown(result) => app.bots_ui.files.error = result.err(),
        BotFilesRead::File { path, result } => {
            if app.bots_ui.files.open_path() != Some(path.as_str()) {
                return;
            }
            let body = match result {
                Ok(BotFileBody::Text(content)) => {
                    let cut = content.lines().count() > MOST_LINES;
                    let lines = content.lines().take(MOST_LINES).collect::<Vec<_>>().join("\n");
                    OpenBody::Text { lines, cut }
                }
                Ok(BotFileBody::Image(bytes)) => OpenBody::Image(app.shell_cores.image_cache.load(bytes)),
                Ok(BotFileBody::None(note)) => OpenBody::Note(note),
                Err(error) => OpenBody::Failed(error),
            };
            app.bots_ui.files.open = Some((path, body));
        }
    }
}

fn note(message: impl Into<String>, p: &Pal, t: &Type) -> El {
    text(message.into()).font(t.small).color(p.text2)
}

fn failure(message: &str, p: &Pal, t: &Type) -> El {
    row()
        .role("alert")
        .gap(6.0)
        .items_center()
        .child(text(message.to_owned()).font(t.small).color(p.status(aiden_ui::pal::Tone::Red).ink))
        .child(
            Button::new("bot-files-retry", "Try again")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(|app: &mut App, _| load(app))
                .build(p, t),
        )
}

/// The Files tab.
pub(super) fn view(app: &App, p: &Pal, t: &Type) -> El {
    let panel = &app.bots_ui.files;
    let mut body = col().key("bot-files").w_full().gap(8.0);
    if let Some((path, shown)) = &panel.open {
        let reveal = path.clone();
        body = body
            .child(
                row()
                    .gap(6.0)
                    .items_center()
                    .child(
                        Button::new("bot-files-all", "All files")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .on_press(|app: &mut App, _| {
                                app.bots_ui.files.open = None;
                                app.bots_ui.files.error = None;
                            })
                            .build(p, t),
                    )
                    .child(
                        Button::new("bot-files-reveal", "Show in Finder")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .on_press(move |app: &mut App, _| show_in_folder(app, reveal.clone()))
                            .build(p, t),
                    ),
            )
            .child(text(path.clone()).key("bot-files-heading").role("heading").font(t.strong).color(p.text));
        if let Some(error) = &panel.error {
            let error = text(error.clone()).font(t.small).color(p.status(aiden_ui::pal::Tone::Red).ink);
            body = body.child(row().role("alert").child(error));
        }
        return match shown {
            OpenBody::Loading => body.child(note("Loading…", p, t)),
            OpenBody::Text { lines, cut } => {
                let contents = text(lines.clone()).key("bot-files-contents").font(t.code).color(p.text);
                let body = body.child(contents);
                if *cut { body.child(note("Only the start of this file is shown.", p, t)) } else { body }
            }
            OpenBody::Image(image) => body.child(
                el().key("bot-files-image")
                    .role("img")
                    .label(path.clone())
                    .w_full()
                    .h(280.0)
                    .pixels_fit(image.pixels(), rune::SurfaceFit::Fit),
            ),
            OpenBody::Note(message) => body.child(note(message.clone(), p, t)),
            OpenBody::Failed(error) => body.child(failure(error, p, t)),
        };
    }
    let folder = match &panel.folder {
        None => return body.child(note("Loading…", p, t)),
        Some(Err(error)) => return body.child(failure(error, p, t)),
        Some(Ok(folder)) => folder,
    };
    if folder.files.is_empty() {
        return body.child(note("Files this Bot makes show here.", p, t));
    }
    for (index, file) in folder.files.iter().enumerate() {
        let path = file.path.clone();
        let mut line = row()
            .key(format!("bot-file-{index}"))
            .role("button")
            .label(file.path.clone())
            .focusable(true)
            .w_full()
            .gap(8.0)
            .px(8.0)
            .py(6.0)
            .items_center()
            .hover_fill(p.list_hover)
            .on_press(move |app: &mut App| open_file(app, &path))
            .child(text(file.path.clone()).font(t.small).color(p.text).grow(1.0));
        if let Some(size) = format_file_size(file.size.map(|size| size as f64)) {
            line = line.child(note(size, p, t));
        }
        body = body.child(line);
    }
    if folder.more { body.child(note("More files are in this Bot’s folder.", p, t)) } else { body }
}
