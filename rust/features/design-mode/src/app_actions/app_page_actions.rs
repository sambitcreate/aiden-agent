//! Live app frame page actions (`renderer/design/app-page-actions.ts`):
//! Add view at width, Duplicate page as variant, Move page file to Trash, and
//! `designCanvas:pageFile` undo/redo outcome toasts.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use aiden_design_canvas::canvas_tools::app_page_ledger::{PageFileAction, PageFileFailureReason, PageFileOutcome};
use aiden_design_core::app_devices::AppDevice;
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind};
use aiden_keymap::KeyboardPlatform;
use aiden_ui::toast::{ToastId, ToastKind};

use crate::app_actions::support::{
    APP_SAVE_WINDOW_MS, AppToastAction, AppToastStackExt, FrameFeedbackStore, NamedToastStack, PageActionWriteId,
};

/// Every page action's answer when the pending save didn't land (`UNSAVED`).
pub const UNSAVED: &str = "The canvas couldn't be saved, so nothing was changed.";

/// How long a page action's writes are kept out of 4b's save toast before main answers.
pub const PAGE_ACTION_REPLY_ALLOWANCE_MS: f64 = 60_000.0;

/// How long the Trash's Undo toast waits for the canvas to show the Trash before saying ⌘Z instead.
pub const TRASH_UNDO_WAIT_MS: f64 = 5000.0;

/// A view's requested size: a device preset or a typed viewport (`AppViewSize`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppViewSize {
    Device(AppDevice),
    Custom(AppViewport),
}

/// Which page action is phrasing a refusal message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageActionKind {
    Copy,
    Trash,
    Adopt,
}

/// Optional route/file location main reported for a refusal (`at`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RefusalAt {
    pub route: Option<String>,
    pub file: Option<String>,
}

/// Refusal/error codes for page copy, trash, view, and adopt actions (`PageActionError`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PageActionError {
    ConfigRouter,
    Dynamic,
    Layout,
    NoFile,
    SeveralFiles,
    SpecialFiles,
    RelativeImports,
    RouteLiteral,
    TooMany,
    TooLarge,
    NotRegular,
    Truncated,
    ReadOnly,
    Unavailable,
    NotFound,
    Locked,
    Full,
    Io,
}

impl PageActionError {
    /// Whether Aiden can still carry out this refusal via chat (`ASK_AIDEN`).
    pub fn offers_ask_aiden(self) -> bool {
        matches!(
            self,
            Self::ConfigRouter
                | Self::Dynamic
                | Self::Layout
                | Self::NoFile
                | Self::SeveralFiles
                | Self::SpecialFiles
                | Self::RelativeImports
                | Self::RouteLiteral
                | Self::TooMany
                | Self::TooLarge
                | Self::NotRegular
                | Self::Truncated
        )
    }
}

/// Why a copy, Trash, or Adopt was refused, in one plain line (`pageActionMessage`).
pub fn page_action_message(error: PageActionError, action: PageActionKind, at: &RefusalAt) -> String {
    let verb = match action {
        PageActionKind::Copy => "copied",
        PageActionKind::Trash => "moved to the Trash",
        PageActionKind::Adopt => "adopted",
    };
    let adopt = action == PageActionKind::Adopt;
    match error {
        PageActionError::ConfigRouter => {
            if adopt {
                "This app sets its routes in code, so this direction can't be adopted from here.".to_owned()
            } else {
                format!("This app sets its routes in code, so its page files can't be {verb} from here.")
            }
        }
        PageActionError::Dynamic => {
            if adopt {
                let target = at.route.as_deref().unwrap_or("One of these pages");
                format!("{target} comes from a dynamic route, so its file serves other pages too.")
            } else if action == PageActionKind::Copy {
                "This page comes from a dynamic route, so copying its file would copy every page it serves.".to_owned()
            } else {
                "This page comes from a dynamic route, so its file serves other pages too.".to_owned()
            }
        }
        PageActionError::Layout => {
            if adopt {
                match at.route.as_deref() {
                    Some(route) => format!("The file that makes {route} is also the layout of the pages under it."),
                    None => "One of these page files is also the layout of the pages under it.".to_owned(),
                }
            } else {
                "This page's file is also the layout of the pages under it.".to_owned()
            }
        }
        PageActionError::NoFile => {
            if adopt {
                let target = at.route.as_deref().unwrap_or("one of these pages");
                format!("No single file in the app makes {target}.")
            } else {
                "No single file in the app makes this page.".to_owned()
            }
        }
        PageActionError::SeveralFiles => {
            if adopt {
                let target = at.route.as_deref().unwrap_or("one of these pages");
                format!("More than one file makes {target}, so it isn't clear which one to use.")
            } else {
                "More than one file makes this page, so it isn't clear which one to use.".to_owned()
            }
        }
        PageActionError::SpecialFiles => {
            if adopt {
                "This direction's folder has its own layout or loading files, which the page would lose.".to_owned()
            } else {
                "This page's folder has its own layout or loading files, which a copy in another folder would lose."
                    .to_owned()
            }
        }
        PageActionError::RelativeImports => {
            if adopt {
                "This direction imports files beside it, which would break in the page's folder.".to_owned()
            } else {
                "This page imports files beside it, so a copy in another folder would break.".to_owned()
            }
        }
        PageActionError::RouteLiteral => {
            if adopt {
                "This direction's route path couldn't be changed safely to the page's.".to_owned()
            } else {
                "This page's route path couldn't be updated safely in a copy.".to_owned()
            }
        }
        PageActionError::TooMany => {
            if adopt {
                "This page has more directions than Adopt can take at once.".to_owned()
            } else {
                "This page already has copies up to -v9.".to_owned()
            }
        }
        PageActionError::TooLarge => {
            if adopt {
                match at.file.as_deref() {
                    Some(file) => format!("{file} is too large to be adopted here."),
                    None => "These page files are too large to be adopted here.".to_owned(),
                }
            } else {
                format!("This page's file is too large to be {verb} here.")
            }
        }
        PageActionError::NotRegular => {
            if adopt {
                let target = at.file.as_deref().unwrap_or("One of these page files");
                format!("{target} is a link or not a regular file, so Adopt can't change it.")
            } else {
                "This page's file is a link or not a regular file, so it was left alone.".to_owned()
            }
        }
        PageActionError::Truncated => {
            if adopt {
                "This app has too many files to be sure which ones make these pages.".to_owned()
            } else {
                "This app has too many files to be sure which one makes this page.".to_owned()
            }
        }
        PageActionError::ReadOnly => "This workspace can't change files, so nothing was changed.".to_owned(),
        PageActionError::Locked => {
            if adopt {
                "A frame or group this would change is locked. Unlock the frames first.".to_owned()
            } else {
                "This frame, or a frame of its page, is locked.".to_owned()
            }
        }
        PageActionError::Full => "There isn't room on this page for another frame.".to_owned(),
        PageActionError::NotFound => "This frame is no longer on the canvas.".to_owned(),
        PageActionError::Unavailable => "This isn't available for this chat right now.".to_owned(),
        PageActionError::Io => match action {
            PageActionKind::Copy => "The page's file couldn't be copied.".to_owned(),
            PageActionKind::Trash => "The page's file couldn't be moved to the Trash.".to_owned(),
            PageActionKind::Adopt => "The page's files couldn't be changed.".to_owned(),
        },
    }
}

/// `"a"`, `"a and b"`, `"a, b and c"`.
fn listed(files: &[String]) -> String {
    match files {
        [] => String::new(),
        [only] => only.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Where each file an Adopt failure couldn't put back is (`adoptUnrestoredMessage`).
pub fn adopt_unrestored_message(unrestored: &[String], original: Option<&str>) -> String {
    if unrestored.is_empty() {
        return String::new();
    }
    let Some(orig) = original else {
        let pronoun = if unrestored.len() == 1 { "it was" } else { "they were" };
        return format!("Adopt couldn't finish. {} couldn't be put back as {pronoun}.", listed(unrestored));
    };
    let sentences: Vec<String> = unrestored
        .iter()
        .map(|file| {
            if file == orig {
                format!("{file} couldn't be put back as it was.")
            } else {
                format!("{file} is in the Trash.")
            }
        })
        .collect();
    format!("Adopt couldn't finish. {}", sentences.join(" "))
}

/// The path a frame's page's first copy would have, for Ask Aiden's note (`firstVariantPath`).
pub fn first_variant_path(route: &str) -> String {
    let mut page = match route.find(['?', '#']) {
        Some(cut) => &route[..cut],
        None => route,
    };
    while page.len() > 1 && page.ends_with('/') {
        page = &page[..page.len() - 1];
    }
    if page == "/" {
        return "/index-v2".to_owned();
    }
    let bytes = page.as_bytes();
    let stripped = if bytes.len() >= 3
        && bytes[bytes.len() - 3] == b'-'
        && bytes[bytes.len() - 2] == b'v'
        && (b'2'..=b'9').contains(&bytes[bytes.len() - 1])
    {
        &page[..bytes.len() - 3]
    } else {
        page
    };
    format!("{stripped}-v2")
}

/// The page path a frame shows, without its query, hash or trailing slash (`pageOf`).
fn page_of(route: Option<&str>) -> &str {
    let value = route.unwrap_or("/");
    let mut page = match value.find(['?', '#']) {
        Some(cut) => &value[..cut],
        None => value,
    };
    while page.len() > 1 && page.ends_with('/') {
        page = &page[..page.len() - 1];
    }
    page
}

/// What a `designCanvas:pageFile` outcome says, in its own chat (`pageFileMessage`).
pub fn page_file_message(outcome: &PageFileOutcome) -> String {
    match outcome {
        PageFileOutcome::Done { file, n, done, .. } => {
            let version = n.map_or_else(|| "the direction".to_owned(), |v| format!("v{v}"));
            match done {
                PageFileAction::Trash => format!("Moved {file} to the Trash."),
                PageFileAction::Restore => format!("Put {file} back."),
                PageFileAction::AdoptUndo => format!("Put back {version}'s page and {file}."),
                PageFileAction::AdoptRedo => format!("Adopted {version} again into {file}."),
            }
        }
        PageFileOutcome::Failed { file, n, failed, reason, left, in_trash, unrestored, .. } => {
            let version = n.map_or_else(|| "the direction".to_owned(), |v| format!("v{v}"));
            let head = match reason {
                PageFileFailureReason::Changed => format!("{file} changed since, so it was left as it is."),
                PageFileFailureReason::Exists => format!("Something is already at {file}, so it wasn't put back."),
                PageFileFailureReason::Io => match failed {
                    PageFileAction::Trash => format!("{file} couldn't be moved to the Trash."),
                    PageFileAction::AdoptRedo => format!("{file} couldn't be changed."),
                    PageFileAction::Restore | PageFileAction::AdoptUndo => format!("{file} couldn't be put back."),
                },
            };
            let left_slice = left.as_deref().unwrap_or(&[]);
            let in_trash_slice = in_trash.as_deref().unwrap_or(&[]);
            let stopped_at = in_trash_slice.iter().any(|entry| entry == file);
            let other_in_trash: Vec<String> = in_trash_slice.iter().filter(|entry| *entry != file).cloned().collect();
            let mut parts = vec![head];
            if !left_slice.is_empty() {
                let verb = if left_slice.len() == 1 { "was" } else { "were" };
                parts.push(format!("{} {verb} put back.", listed(left_slice)));
            }
            if stopped_at {
                if other_in_trash.is_empty() {
                    parts.push("It is still in the Trash.".to_owned());
                } else {
                    parts.push(format!("It and {} are still in the Trash.", listed(&other_in_trash)));
                }
            } else if !other_in_trash.is_empty() {
                let verb = if other_in_trash.len() == 1 { "is" } else { "are" };
                parts.push(format!("{} {verb} still in the Trash.", listed(&other_in_trash)));
            }
            if *failed == PageFileAction::AdoptUndo && left_slice.is_empty() && !stopped_at && other_in_trash.is_empty()
            {
                parts.push(format!("{version}'s file and any other direction files are still in the Trash."));
            }
            let unrestored_msg = adopt_unrestored_message(unrestored.as_deref().unwrap_or(&[]), None);
            if !unrestored_msg.is_empty() {
                parts.push(unrestored_msg);
            }
            parts.join(" ")
        }
    }
}

/// Starts a quiet write window for a page action (`quietPageActionWrites`).
pub fn quiet_page_action_writes(
    writes: &mut FrameFeedbackStore,
    workspace_id: &str,
    app_root: &str,
    now_ms: f64,
) -> PageActionWriteId {
    writes.note_page_action_write(
        workspace_id,
        app_root,
        now_ms,
        now_ms + PAGE_ACTION_REPLY_ALLOWANCE_MS + APP_SAVE_WINDOW_MS as f64,
    )
}

/// Closes a quiet write window `APP_SAVE_WINDOW_MS` after main replied.
pub fn finish_quiet_page_action_writes(writes: &mut FrameFeedbackStore, handle: PageActionWriteId, now_ms: f64) {
    writes.set_page_action_write_until(handle, now_ms + APP_SAVE_WINDOW_MS as f64);
}

/// Reply from `designCanvas:addAppView`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddAppViewReply {
    Ok,
    BadSize,
    Error(PageActionError),
}

/// Reply from `designCanvas:appPageVariant` (`duplicateAppPage`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DuplicateAppPageReply {
    Ok {
        file: String,
    },
    Error {
        error: PageActionError,
        /// When the canvas couldn't be saved after creating the file (`kept`).
        kept: Option<String>,
        /// When an empty file was left behind on failure (`empty`).
        empty: Option<String>,
    },
}

/// Reply from `designCanvas:appPageTrash` (`trashAppPage`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrashAppPageReply {
    Ok {
        trashed: String,
        route: String,
        removed: Vec<String>,
        revision: u64,
    },
    Error {
        error: PageActionError,
        /// `"failed"` when the file went to Trash but the canvas couldn't update and restore failed.
        restore_failed: bool,
    },
}

/// Handle for an in-flight copy or trash operation so tests/hosts can settle flush and IPC
/// independently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PageActionOpId(pub u64);

#[derive(Clone, Debug)]
struct InFlightDuplicate {
    frame_id: String,
    quiet: PageActionWriteId,
    sent: bool,
}

#[derive(Clone, Debug)]
struct InFlightTrash {
    frame_id: String,
    dimmed_ids: Vec<String>,
    quiet: PageActionWriteId,
    sent: bool,
}

#[derive(Clone, Debug)]
struct PendingTrashToast {
    file: String,
    deadline_ms: f64,
}

/// Side effect requested by [`AppPageActionsController`] for the host/canvas to apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageActionEffect {
    /// Focus the canvas (`unless_moved` leaves focus if the user moved elsewhere).
    FocusCanvas { unless_moved: bool },
    /// Trigger canvas undo.
    Undo,
    /// Queue a note on a frame for Aiden.
    QueueOnFrame { frame_id: String, note: String },
}

/// State machine mirroring `useAppPageActions` (`renderer/design/app-page-actions.ts`).
#[derive(Clone, Debug)]
pub struct AppPageActionsController {
    chat_id: String,
    workspace_id: String,
    platform: KeyboardPlatform,
    next_op: u64,
    busy: BTreeSet<String>,
    trashing: BTreeSet<String>,
    in_flight_duplicate: HashMap<PageActionOpId, InFlightDuplicate>,
    in_flight_trash: HashMap<PageActionOpId, InFlightTrash>,
    pending_trash: BTreeMap<u64, PendingTrashToast>,
}

impl AppPageActionsController {
    /// Creates a controller for `(chat_id, workspace_id)`.
    pub fn new(chat_id: impl Into<String>, workspace_id: impl Into<String>, platform: KeyboardPlatform) -> Self {
        Self {
            chat_id: chat_id.into(),
            workspace_id: workspace_id.into(),
            platform,
            next_op: 0,
            busy: BTreeSet::new(),
            trashing: BTreeSet::new(),
            in_flight_duplicate: HashMap::new(),
            in_flight_trash: HashMap::new(),
            pending_trash: BTreeMap::new(),
        }
    }

    /// Frame ids currently dimmed while a Trash action runs.
    pub fn trashing(&self) -> &BTreeSet<String> {
        &self.trashing
    }

    fn undo_key(&self) -> &'static str {
        match self.platform {
            KeyboardPlatform::Darwin => "⌘Z",
            KeyboardPlatform::Linux | KeyboardPlatform::Other => "Ctrl+Z",
        }
    }

    fn frame_of<'a>(doc: &'a DesignCanvas, id: &str) -> Option<&'a DesignFrame> {
        doc.frames.iter().find(|entry| entry.id == id)
    }

    fn build_ask_aiden_note(doc: &DesignCanvas, frame_id: &str, action: PageActionKind) -> String {
        let route = Self::frame_of(doc, frame_id).and_then(|f| f.route.as_deref()).unwrap_or("/");
        match action {
            PageActionKind::Copy => {
                format!("Duplicate this page as a variant named {}.", first_variant_path(route))
            }
            PageActionKind::Trash | PageActionKind::Adopt => "Move this page's file to the Trash.".to_owned(),
        }
    }

    fn refuse(
        frame_id: &str,
        error: PageActionError,
        action: PageActionKind,
        extra: &str,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) {
        let message = format!("{}{extra}", page_action_message(error, action, &RefusalAt::default()));
        if !error.offers_ask_aiden() {
            toasts.error(message, now_ms);
            return;
        }
        toasts.push_named(
            None,
            ToastKind::Error,
            message,
            Some(("Ask Aiden".to_owned(), AppToastAction::AskAiden { frame_id: frame_id.to_owned(), action })),
            now_ms,
        );
    }

    fn show_trash_toast(&self, file: &str, with_undo: bool, doc_token: u64, toasts: &mut NamedToastStack, now_ms: f64) {
        let key = self.undo_key();
        if !with_undo {
            toasts.push(format!("Moved {file} to the Trash. Press {key} to undo."), now_ms);
            return;
        }
        toasts.push_named(
            None,
            ToastKind::Normal,
            format!("Moved {file} to the Trash."),
            Some(("Undo".to_owned(), AppToastAction::TrashUndo { doc_token })),
            now_ms,
        );
    }

    /// Handles a finished `addAppView` flush + reply.
    pub fn finish_add_app_view(
        &self,
        flushed: bool,
        reply: Option<AddAppViewReply>,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) {
        if !flushed {
            toasts.error(UNSAVED, now_ms);
            return;
        }
        match reply {
            Some(AddAppViewReply::Ok) => {}
            None => {
                toasts.error(
                    page_action_message(PageActionError::Unavailable, PageActionKind::Copy, &RefusalAt::default()),
                    now_ms,
                );
            }
            Some(AddAppViewReply::BadSize) => {
                toasts.error("A view needs a whole width and height from 200 to 4000.", now_ms);
            }
            Some(AddAppViewReply::Error(err)) => {
                toasts.error(page_action_message(err, PageActionKind::Copy, &RefusalAt::default()), now_ms);
            }
        }
    }

    /// Starts `duplicateAppPage(id)`: opens the quiet write window at click time before flush/IPC.
    pub fn start_duplicate_app_page(
        &mut self,
        id: &str,
        doc: &DesignCanvas,
        writes: &mut FrameFeedbackStore,
        now_ms: f64,
    ) -> Option<PageActionOpId> {
        let frame = Self::frame_of(doc, id)?;
        if self.busy.contains(id) || frame.kind != DesignFrameKind::App {
            return None;
        }
        self.busy.insert(id.to_owned());
        let app_root = frame.app_root.as_deref().unwrap_or(".");
        let quiet = quiet_page_action_writes(writes, &self.workspace_id, app_root, now_ms);
        self.next_op += 1;
        let op = PageActionOpId(self.next_op);
        self.in_flight_duplicate.insert(op, InFlightDuplicate { frame_id: id.to_owned(), quiet, sent: false });
        Some(op)
    }

    /// Settles the flush step of an in-flight `duplicateAppPage`. Returns `true` if IPC should be sent.
    pub fn resolve_duplicate_flush(
        &mut self,
        op: PageActionOpId,
        flushed: bool,
        writes: &mut FrameFeedbackStore,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> bool {
        if !flushed {
            if let Some(entry) = self.in_flight_duplicate.remove(&op) {
                self.busy.remove(&entry.frame_id);
                writes.clear_page_action_write(entry.quiet);
                toasts.error(UNSAVED, now_ms);
            }
            return false;
        }
        if let Some(entry) = self.in_flight_duplicate.get_mut(&op) {
            entry.sent = true;
            return true;
        }
        false
    }

    /// Settles the IPC reply of an in-flight `duplicateAppPage`.
    pub fn resolve_duplicate_reply(
        &mut self,
        op: PageActionOpId,
        reply: DuplicateAppPageReply,
        writes: &mut FrameFeedbackStore,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) {
        let Some(entry) = self.in_flight_duplicate.remove(&op) else {
            return;
        };
        match reply {
            DuplicateAppPageReply::Ok { file } => {
                toasts.success(format!("Copied the page's file to {file}."), now_ms);
            }
            DuplicateAppPageReply::Error { error, kept, empty } => {
                if let Some(kept_path) = kept {
                    toasts.error(
                        format!("The canvas couldn't be saved, so the copy wasn't added. It's still at {kept_path}."),
                        now_ms,
                    );
                } else {
                    let extra =
                        empty.as_deref().map_or_else(String::new, |p| format!(" An empty file was left at {p}."));
                    Self::refuse(&entry.frame_id, error, PageActionKind::Copy, &extra, toasts, now_ms);
                }
            }
        }
        self.busy.remove(&entry.frame_id);
        if entry.sent {
            finish_quiet_page_action_writes(writes, entry.quiet, now_ms);
        } else {
            writes.clear_page_action_write(entry.quiet);
        }
    }

    /// Starts `trashAppPage(id)`: dims all frames of that page, focuses canvas, and opens the quiet
    /// write window at click time.
    pub fn start_trash_app_page(
        &mut self,
        id: &str,
        doc: &DesignCanvas,
        writes: &mut FrameFeedbackStore,
        now_ms: f64,
    ) -> Option<(PageActionOpId, Vec<PageActionEffect>)> {
        let frame = Self::frame_of(doc, id)?;
        if self.busy.contains(id) || frame.kind != DesignFrameKind::App {
            return None;
        }
        self.busy.insert(id.to_owned());
        let app_root = frame.app_root.as_deref().unwrap_or(".");
        let page = page_of(frame.route.as_deref());
        let dimmed_ids: Vec<String> = doc
            .frames
            .iter()
            .filter(|entry| {
                entry.kind == DesignFrameKind::App
                    && entry.app_root.as_deref().unwrap_or(".") == app_root
                    && page_of(entry.route.as_deref()) == page
            })
            .map(|entry| entry.id.clone())
            .collect();
        for dim in &dimmed_ids {
            self.trashing.insert(dim.clone());
        }
        let quiet = quiet_page_action_writes(writes, &self.workspace_id, app_root, now_ms);
        self.next_op += 1;
        let op = PageActionOpId(self.next_op);
        self.in_flight_trash.insert(op, InFlightTrash { frame_id: id.to_owned(), dimmed_ids, quiet, sent: false });
        Some((op, vec![PageActionEffect::FocusCanvas { unless_moved: false }]))
    }

    /// Settles the flush step of an in-flight `trashAppPage`. Returns `true` if IPC should be sent.
    pub fn resolve_trash_flush(
        &mut self,
        op: PageActionOpId,
        flushed: bool,
        writes: &mut FrameFeedbackStore,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> bool {
        if !flushed {
            if let Some(entry) = self.in_flight_trash.remove(&op) {
                for id in &entry.dimmed_ids {
                    self.trashing.remove(id);
                }
                self.busy.remove(&entry.frame_id);
                writes.clear_page_action_write(entry.quiet);
                toasts.error(UNSAVED, now_ms);
            }
            return false;
        }
        if let Some(entry) = self.in_flight_trash.get_mut(&op) {
            entry.sent = true;
            return true;
        }
        false
    }

    /// Settles the IPC reply of an in-flight `trashAppPage`.
    #[allow(clippy::too_many_arguments, reason = "explicit state inputs without global mutable singletons")]
    pub fn resolve_trash_reply(
        &mut self,
        op: PageActionOpId,
        reply: TrashAppPageReply,
        doc: &DesignCanvas,
        doc_token: u64,
        writes: &mut FrameFeedbackStore,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> Vec<PageActionEffect> {
        let Some(entry) = self.in_flight_trash.remove(&op) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        for id in &entry.dimmed_ids {
            self.trashing.remove(id);
        }
        match reply {
            TrashAppPageReply::Error { error, restore_failed } => {
                if restore_failed {
                    toasts.error(
                        "The page's file is in the Trash, but the canvas couldn't change. Put the file back from the Trash.",
                        now_ms,
                    );
                } else {
                    Self::refuse(&entry.frame_id, error, PageActionKind::Trash, "", toasts, now_ms);
                }
            }
            TrashAppPageReply::Ok { trashed, revision, .. } => {
                effects.push(PageActionEffect::FocusCanvas { unless_moved: true });
                if doc.revision >= revision {
                    self.show_trash_toast(&trashed, doc.revision == revision, doc_token, toasts, now_ms);
                } else {
                    self.pending_trash.insert(
                        revision,
                        PendingTrashToast { file: trashed, deadline_ms: now_ms + TRASH_UNDO_WAIT_MS },
                    );
                }
            }
        }
        self.busy.remove(&entry.frame_id);
        if entry.sent {
            finish_quiet_page_action_writes(writes, entry.quiet, now_ms);
        } else {
            writes.clear_page_action_write(entry.quiet);
        }
        effects
    }

    /// Layout watch: runs whenever `doc.revision` updates so pending Trash toasts appear as soon as
    /// the canvas reaches their revision.
    pub fn on_doc_updated(&mut self, doc: &DesignCanvas, doc_token: u64, toasts: &mut NamedToastStack, now_ms: f64) {
        let ready: Vec<u64> = self.pending_trash.keys().copied().filter(|&rev| doc.revision >= rev).collect();
        for rev in ready {
            if let Some(entry) = self.pending_trash.remove(&rev) {
                self.show_trash_toast(&entry.file, doc.revision == rev, doc_token, toasts, now_ms);
            }
        }
    }

    /// Advances timers so any Trash whose revision never reached the canvas toasts without Undo
    /// after [`TRASH_UNDO_WAIT_MS`].
    pub fn tick(&mut self, toasts: &mut NamedToastStack, now_ms: f64) {
        let expired: Vec<u64> = self
            .pending_trash
            .iter()
            .filter_map(|(&rev, entry)| (now_ms >= entry.deadline_ms).then_some(rev))
            .collect();
        for rev in expired {
            if let Some(entry) = self.pending_trash.remove(&rev) {
                self.show_trash_toast(&entry.file, false, 0, toasts, now_ms);
            }
        }
    }

    /// Handles a `designCanvas:pageFile` notification, toasting only in its own chat.
    pub fn on_page_file_outcome(&self, outcome: &PageFileOutcome, toasts: &mut NamedToastStack, now_ms: f64) {
        let outcome_chat_id = match outcome {
            PageFileOutcome::Done { chat_id, .. } | PageFileOutcome::Failed { chat_id, .. } => chat_id.as_str(),
        };
        if outcome_chat_id != self.chat_id {
            return;
        }
        let message = page_file_message(outcome);
        match outcome {
            PageFileOutcome::Done { .. } => {
                toasts.push(message, now_ms);
            }
            PageFileOutcome::Failed { .. } => {
                toasts.error(message, now_ms);
            }
        }
    }

    /// Handles clicking a toast action button produced by this controller, building any Ask Aiden
    /// note at click time from `latest_doc` (matching TS `app-page-actions.ts:259`).
    pub fn on_toast_action(
        &self,
        toast_id: ToastId,
        latest_doc: &DesignCanvas,
        current_doc_token: u64,
        queue_on_frame_ok: impl FnOnce(&str, &str) -> bool,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> Option<PageActionEffect> {
        let action = toasts.action_of(toast_id)?.clone();
        match action {
            AppToastAction::TrashUndo { doc_token } => {
                if current_doc_token == doc_token {
                    Some(PageActionEffect::Undo)
                } else {
                    toasts.push(
                        format!("The canvas changed since the Trash. Press {} to undo it.", self.undo_key()),
                        now_ms,
                    );
                    None
                }
            }
            AppToastAction::AskAiden { frame_id, action } => {
                let note = Self::build_ask_aiden_note(latest_doc, &frame_id, action);
                if queue_on_frame_ok(&frame_id, &note) {
                    toasts.push("Added a note for Aiden on this frame. It goes with your next message.", now_ms);
                    Some(PageActionEffect::QueueOnFrame { frame_id, note })
                } else {
                    None
                }
            }
            AppToastAction::AdoptUndo { .. } | AppToastAction::Custom(_) => None,
        }
    }
}
