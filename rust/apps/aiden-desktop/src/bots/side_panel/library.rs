//! The panel's Library: what is in the Bot's own folder, and one file at a time.
//!
//! Every path goes through the same confined readers as the `bots:files:*` handlers, off the UI
//! thread. Nothing here writes, and a file is shown in its folder, never opened.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use aiden_bot_handlers::bot_files::{BOT_FILES_REVEAL_CHANNEL, read_bot_folder_image};
use aiden_feature_bots::bot_panel::library::{BotLibraryProps, bot_library, settle_library_focus};
use aiden_feature_bots::bot_panel::{
    BotFilesHost, BotFilesState, FileViewerState, FilesReply, WorkspaceFileDocument, WorkspaceFileEntry,
    WorkspaceFileIndex, WorkspaceFileKind, WorkspaceImageDocument,
};
use aiden_remote_host::workspace_files as folder;
use aiden_ui::components::field::Focus;
use aiden_ui::{Pal, Type};
use rune::{El, Tx};
use serde_json::json;

use super::super::DesktopBots;
use super::super::live::BotUiOutcome;
use super::start_of_today;
use crate::app::App;

/// What a background read brought. A token names the read the Library still waits for.
#[derive(Debug, Clone)]
pub enum BotFilesRead {
    List { token: u64, result: Result<WorkspaceFileIndex, String> },
    Text { token: u64, result: Result<WorkspaceFileDocument, String> },
    Image { token: u64, result: Result<WorkspaceImageDocument, String> },
    Shown { path: String, result: Result<(), String> },
}

/// What the Library asked for since the last look.
enum Ask {
    List,
    Text(String),
    Image(String),
    Reveal(String),
}

/// Keeps what the Library asks for until [`send`] can reach the Bot's folder.
struct Asks(Rc<RefCell<Vec<Ask>>>);

impl BotFilesHost for Asks {
    fn files_list(&mut self, _: &str) -> FilesReply<WorkspaceFileIndex> {
        self.0.borrow_mut().push(Ask::List);
        FilesReply::Pending
    }

    fn files_read(&mut self, _: &str, path: &str) -> FilesReply<WorkspaceFileDocument> {
        self.0.borrow_mut().push(Ask::Text(path.to_owned()));
        FilesReply::Pending
    }

    fn files_read_image(&mut self, _: &str, path: &str) -> FilesReply<WorkspaceImageDocument> {
        self.0.borrow_mut().push(Ask::Image(path.to_owned()));
        FilesReply::Pending
    }

    fn files_reveal(&mut self, _: &str, path: &str) -> Result<String, String> {
        self.0.borrow_mut().push(Ask::Reveal(path.to_owned()));
        Ok(path.to_owned())
    }
}

/// The Library of the open Bot.
pub struct Library {
    pub state: BotFilesState,
    asks: Rc<RefCell<Vec<Ask>>>,
    image: Option<rune::Image>,
    search_focused: bool,
}

impl Library {
    pub(super) fn of(bot_id: &str, bot_name: &str) -> Self {
        let asks = Rc::new(RefCell::new(Vec::new()));
        let host = Rc::new(RefCell::new(Asks(Rc::clone(&asks))));
        Self { state: BotFilesState::new(bot_id, bot_name, false, host), asks, image: None, search_focused: false }
    }
}

impl Default for Library {
    fn default() -> Self {
        Self::of("", "")
    }
}

fn state(app: &mut App) -> &mut BotFilesState {
    &mut app.bots_ui.side_panel.library.state
}

impl DesktopBots {
    fn read_files_async(
        self: &Arc<Self>,
        bot_id: &str,
        read: impl FnOnce(Result<&std::path::Path, String>) -> BotFilesRead + Send + 'static,
    ) {
        let workspace = Arc::clone(&self.runtime.managed_workspace);
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let bot = bot_id.clone();
            let work = tokio::task::spawn_blocking(move || match workspace.resolve(&bot) {
                Ok(home) => read(Ok(std::path::Path::new(&home.home_path))),
                Err(error) => read(Err(error.to_string())),
            });
            match work.await {
                Ok(read) => bots.live.report(BotUiOutcome::Files { bot_id, read }),
                Err(error) => bots.live.report(BotUiOutcome::Stop { result: Err(error.to_string()) }),
            }
        });
    }
}

fn read_list(home: &std::path::Path) -> Result<WorkspaceFileIndex, String> {
    let index = folder::list_workspace_files(home).map_err(|error| error.message)?;
    // Neither a folder nor a link is a file of the Library's (`bot-panel-library.ts`).
    let files = index.entries.into_iter().filter(|entry| entry.kind == folder::WorkspaceFileKind::File);
    let entries = files.map(|entry| WorkspaceFileEntry {
        kind: WorkspaceFileKind::File,
        path: entry.path,
        name: entry.name,
        parent_path: entry.parent_path,
        modified_at: entry.modified_at,
        size: entry.size.map(|size| size as f64),
        depth: u32::try_from(entry.depth).ok(),
    });
    Ok(WorkspaceFileIndex {
        entries: entries.collect(),
        truncated: index.truncated,
        skipped_directories: index.skipped_directories,
        root_path: None,
    })
}

fn read_text(home: &std::path::Path, path: &str) -> Result<WorkspaceFileDocument, String> {
    let document = folder::read_workspace_file(home, path, None, None).map_err(|error| error.message)?;
    Ok(WorkspaceFileDocument {
        path: document.path,
        content: document.content,
        size: Some(document.size as f64),
        modified_at: Some(document.modified_at),
        version: Some(document.version),
    })
}

fn read_image(home: &std::path::Path, path: &str) -> Result<WorkspaceImageDocument, String> {
    let image = read_bot_folder_image(home, path)?;
    Ok(WorkspaceImageDocument {
        path: image.path,
        mime_type: image.mime_type,
        data: image.data,
        size: image.size as f64,
        modified_at: image.modified_at,
    })
}

/// Sends what the Library asked for. Of two reads of a kind only the newest still counts.
fn send(app: &App) {
    if !app.services.bots.can_run() {
        return;
    }
    let library = &app.bots_ui.side_panel.library;
    let asks = std::mem::take(&mut *library.asks.borrow_mut());
    if asks.is_empty() {
        return;
    }
    let bot_id = library.state.bot_id.clone();
    let (mut list, mut document) = (false, None);
    for ask in asks {
        match ask {
            Ask::List => list = true,
            Ask::Reveal(path) => reveal(app, &bot_id, path),
            text_or_image => document = Some(text_or_image),
        }
    }
    let bots = &app.services.bots;
    if list && let Some(token) = library.state.pending_list_token() {
        bots.read_files_async(&bot_id, move |home| BotFilesRead::List { token, result: home.and_then(read_list) });
    }
    match (document, library.state.pending_read_token(), library.state.pending_image_token()) {
        (Some(Ask::Text(path)), Some(token), _) => bots.read_files_async(&bot_id, move |home| BotFilesRead::Text {
            token,
            result: home.and_then(|home| read_text(home, &path)),
        }),
        (Some(Ask::Image(path)), _, Some(token)) => bots.read_files_async(&bot_id, move |home| BotFilesRead::Image {
            token,
            result: home.and_then(|home| read_image(home, &path)),
        }),
        _ => {}
    }
}

fn reveal(app: &App, bot_id: &str, path: String) {
    let (bots, bot_id) = (Arc::clone(&app.services.bots), bot_id.to_owned());
    app.services.bots.spawn(async move {
        let input = json!({ "botId": bot_id, "path": path });
        let result = bots.call(BOT_FILES_REVEAL_CHANNEL, input).await.map(|_| ());
        BotUiOutcome::Files { bot_id, read: BotFilesRead::Shown { path, result } }
    });
}

/// A read arrived; one for another Bot, or one a newer read replaced, is dropped.
pub(in crate::bots) fn land(app: &mut App, bot_id: &str, read: BotFilesRead) {
    let library = &mut app.bots_ui.side_panel.library;
    if library.state.bot_id != bot_id {
        return;
    }
    match read {
        BotFilesRead::List { token, result } => {
            library.state.resolve_list(token, result);
        }
        BotFilesRead::Text { token, result } => {
            library.state.resolve_read(token, result);
        }
        BotFilesRead::Image { token, result } => {
            let bytes = result.as_ref().ok().map(|image| image.data.clone());
            if library.state.resolve_image(token, result)
                && let Some(bytes) = bytes
            {
                library.image = Some(app.shell_cores.image_cache.load(bytes));
            }
        }
        BotFilesRead::Shown { path, result } => {
            if library.state.path.as_deref() == Some(path.as_str()) {
                library.state.reveal_error = result.err();
            }
        }
    }
}

/// Moves the keyboard to what the Library opened, closed or went back to.
pub(super) fn settle_focus(app: &mut App, tx: &mut Tx) {
    let today = start_of_today(app);
    settle_library_focus(state(app), today, tx);
}

/// Keeps the Library level with the panel: `shown` while it is the view on screen.
pub(super) fn poll(app: &mut App, shown: bool, tx: &mut Tx) -> bool {
    let mut changed = false;
    if state(app).active != shown {
        if shown {
            state(app).set_active(true)
        } else {
            state(app).leave_library()
        }
        changed = true;
    }
    if shown {
        let library = &mut app.bots_ui.side_panel.library;
        if !matches!(library.state.viewer, Some(FileViewerState::Image { .. })) {
            library.image = None;
        } else if library.image.as_ref().is_some_and(|image| image.error().is_some()) {
            library.image = None;
            library.state.image_undecodable();
            changed = true;
        }
        let (now, today) = (app.now(), start_of_today(app));
        settle_focus(app, tx);
        let state = state(app);
        let said = state.announcement().to_owned();
        if let Some(wait) = state.settle_announcement(now as f64, today) {
            tx.wake_after(Duration::from_millis(wait.max(1.0) as u64));
        }
        changed |= state.announcement() != said;
    }
    send(app);
    changed
}

pub(super) fn view(s: &App, p: &Pal, t: &Type) -> El {
    let library = &s.bots_ui.side_panel.library;
    let on_a_mac = s.env.platform == aiden_core::Platform::MacOs;
    let props = BotLibraryProps::<App> {
        state: &library.state,
        access: state,
        read: |app| &app.bots_ui.side_panel.library.state,
        search_edit: |app| &mut state(app).search_query_edit,
        search_focus: Focus {
            focused: library.search_focused,
            set: |app, on| app.bots_ui.side_panel.library.search_focused = on,
        },
        start_of_today: start_of_today(s),
        image: library.image.as_ref(),
        reveal_label: if on_a_mac { "Show in Finder" } else { "Show in folder" },
    };
    bot_library(props, p, t)
}
