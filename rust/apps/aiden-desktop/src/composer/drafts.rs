//! What a person typed and did not send. Each chat, a Bot's too, keeps its own words, in memory
//! while the app runs and on this computer across a quit or a crash
//! (`renderer/lib/composer-draft-store.ts`).
//!
//! Text is saved [when the person pauses](aiden_composer_core::draft_store::DraftTimer), and at once
//! when they leave the chat, clear the box or quit. It lives in [`DRAFTS_FILE`], a file of its own
//! that only this account can read and only this module writes: other parts of the app write
//! `rust-ui-state.json` whole, and one of them could put back words from before a save. The writes
//! run on a [worker](Writer), one at a time. Until that file exists, the words come from the Electron
//! app ([`crate::launch::electron_data`]).
//!
//! The files that wait with the words are saved with them ([`super::draft_files`]); Electron forgets
//! those. Review comments and quotes stay in memory only, so that no piece of code or of a page is
//! written to disk unasked, and so do a chosen skill and grabbed page elements with their pictures.
//! A new chat's words come back too, as the sidebar's draft row: Electron keeps them on disk but
//! gives every launch a new draft, so nobody sees them again.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_composer_core::draft_store::DraftTimer;
use aiden_feature_voice::composer_dictation::ComposerDictationPhase;
use aiden_json::{Object, Value};
use aiden_kernel::{Feature, KernelBuilder, KernelError, Phase, Slot, Stage, TeardownWork};
use aiden_shared::browser_element_grab::GrabbedElementContextV1;
use aiden_shell_core::drafts::CreateDraftOptions;
use rune::Tx;

use super::draft_files::{self, Arrivals, BoxFiles, KeptFile};
use crate::app::App;
use crate::bots::message_boxes;
use crate::remote_chat::background::{draft_owner, is_remote_owner};

/// The saved drafts, in the user data folder: an object of chat id to its draft.
pub const DRAFTS_FILE: &str = "rust-composer-drafts.json";
/// How long after a save that failed the next one is tried.
const RETRY_AFTER_MS: i64 = 5_000;

/// What one chat's message box held.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Saved {
    text: String,
    /// A new chat has no record of its own yet: this is the workspace it was started in.
    workspace: Option<String>,
    /// The workspace is a hidden No workspace one, which a launch removes while no chat uses it.
    no_workspace: bool,
    /// It is sent as a Temporary chat.
    temporary: bool,
    files: Vec<KeptFile>,
}

impl Saved {
    fn is_empty(&self) -> bool {
        self.text.is_empty() && self.files.is_empty()
    }
}

type Drafts = BTreeMap<String, Saved>;

/// What was asked to be saved, and what waits to be.
#[derive(Debug, Default)]
struct Saves {
    /// What the writer was last given: once it has written, what is on disk.
    asked: Drafts,
    /// The open chat's words when they were last looked at.
    seen: String,
    timer: DraftTimer,
    /// A save failed: nothing is written before this time.
    retry_at: Option<i64>,
    /// Aiden put something into the open box: it is saved at once.
    now: bool,
    writer: Writer,
    /// Files that are still being read since the launch, by the chat they wait for.
    waiting: BTreeMap<String, Vec<KeptFile>>,
    arrivals: Arrivals,
}

static SAVES: Slot<Saves> = Slot::new_untracked_mut();

/// Writes the drafts away from the window, which a slow disk would hold up. One thread writes at a
/// time and the newest words win, so an older save never lands on a newer one.
#[derive(Debug, Clone, Default)]
struct Writer(Arc<(Mutex<Writes>, Condvar)>);

#[derive(Debug, Default)]
struct Writes {
    next: Option<Drafts>,
    writing: bool,
    /// What the last save that worked put on disk.
    on_disk: Drafts,
    failed: bool,
}

impl Writer {
    fn lock(&self) -> MutexGuard<'_, Writes> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Saves `drafts` on the worker. `done` runs after a save that failed.
    fn save(&self, path: PathBuf, drafts: Drafts, done: impl Fn() + Send + 'static) {
        let mut writes = self.lock();
        writes.next = Some(drafts);
        if std::mem::replace(&mut writes.writing, true) {
            return;
        }
        drop(writes);
        let writer = self.clone();
        std::thread::spawn(move || {
            while let Some(drafts) = writer.take_next() {
                if !writer.write(&path, drafts) {
                    done();
                }
            }
        });
    }

    /// The next drafts to write; with none left the worker is over.
    fn take_next(&self) -> Option<Drafts> {
        let mut writes = self.lock();
        let next = writes.next.take();
        if next.is_none() {
            writes.writing = false;
            self.0.1.notify_all();
        }
        next
    }

    /// The words go first: a large picture or a full disk never keeps them waiting. A file that can't
    /// be written is left out, and tried again.
    fn write(&self, path: &Path, mut drafts: Drafts) -> bool {
        let mut result = crate::ui_state::write_at(path, to_json(&drafts));
        let mut files = Ok(());
        if result.is_ok() && drafts.values().flat_map(|saved| &saved.files).any(|file| !file.is_on_disk()) {
            files = draft_files::write_new(path, drafts.values().flat_map(|saved| &saved.files));
            result = crate::ui_state::write_at(path, to_json(&drafts));
        }
        if result.is_ok() {
            draft_files::sweep(path, drafts.values().flat_map(|saved| &saved.files));
        }
        if let Err(error) = &files {
            eprintln!("aiden: a file of an unsent message could not be saved on this computer: {error}");
        }
        let mut writes = self.lock();
        match result {
            Ok(()) => {
                for saved in drafts.values_mut() {
                    saved.files.retain(KeptFile::is_on_disk);
                }
                writes.on_disk = drafts;
                writes.failed = files.is_err();
                files.is_ok()
            }
            Err(error) => {
                eprintln!("aiden: unsent text could not be saved on this computer: {error}");
                writes.failed = true;
                false
            }
        }
    }

    /// What is on disk, when a save has failed since this was last asked.
    fn take_failure(&self) -> Option<Drafts> {
        let mut writes = self.lock();
        std::mem::take(&mut writes.failed).then(|| writes.on_disk.clone())
    }

    /// Quitting: waits for a save under way, then writes `drafts` unless they are on disk already.
    /// It tries even right after a failed save.
    fn finish(&self, path: &Path, drafts: Drafts) {
        let mut writes = self.lock();
        writes.next = None;
        let writes = self.0.1.wait_while(writes, |writes| writes.writing).unwrap_or_else(PoisonError::into_inner);
        let saved = writes.on_disk == drafts;
        drop(writes);
        if !saved {
            self.write(path, drafts);
        }
    }
}

/// Saves the drafts while the app runs.
pub struct ComposerDrafts;

impl Feature<App> for ComposerDrafts {
    fn id(&self) -> &'static str {
        "composer-drafts"
    }
    fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
        builder.register_slot(&SAVES)?;
        builder.register_slot(&super::chips::ASIDE)?;
        builder.add_stage(Stage::new("composer.save-drafts", Phase::React, tick))?;
        Ok(())
    }
}

/// One message box, and what would be lost with the app.
struct Unsent<'a> {
    id: Cow<'a, str>,
    words: &'a str,
    files: BoxFiles<'a>,
    /// Files of this box that are still being read since the launch.
    waiting: &'a [KeptFile],
}

impl<'a> Unsent<'a> {
    fn new(s: &'a App, id: impl Into<Cow<'a, str>>, words: &'a str, files: BoxFiles<'a>) -> Self {
        let id = id.into();
        let saves = s.kernel.slots.peek(&SAVES);
        let waiting = saves.and_then(|saves| saves.waiting.get(&*id)).map_or(&[][..], Vec::as_slice);
        Self { id, words, files, waiting }
    }

    fn is_empty(&self) -> bool {
        self.words.is_empty() && self.has_only_words()
    }

    fn has_only_words(&self) -> bool {
        self.files.is_empty() && self.waiting.is_empty()
    }

    /// Whether `saved` holds the same files.
    fn holds_what(&self, saved: Option<&Saved>) -> bool {
        let Some(saved) = saved else { return self.has_only_words() };
        self.files.are(self.waiting, &saved.files)
    }
}

/// The open chat's message box: what it holds, or, while an earlier message is only being looked at
/// or dictation shows words it may still change, what it held before; a message still on its way
/// counts until it is taken.
fn open_box(s: &App) -> Unsent<'_> {
    let composer = &s.composer;
    let typed = if composer.history.open {
        &composer.history.saved_draft
    } else if s.composer_dictation.phase != ComposerDictationPhase::Idle && crate::dictation::fills_composer(s) {
        &s.composer_dictation.base_draft
    } else {
        &composer.edit.text
    };
    let id = s.composer_owner.as_str();
    let held = Unsent::new(s, id, typed, BoxFiles::Chat(&composer.attachments));
    if !typed.is_empty() {
        return held;
    }
    let sending = composer.pending_send.as_ref().map(|sent| (&sent.chat_id, &sent.raw_text, &sent.draft_attachments));
    let saving =
        composer.pending_comment_save.as_ref().map(|sent| (&sent.chat_id, &sent.raw_text, &sent.draft_attachments));
    let sent = match sending.or(saving) {
        // A message to another computer is known by this window's draft until its chat is left.
        Some((chat_id, words, files)) if *chat_id == id || is_remote_owner(id) => {
            Unsent::new(s, id, words, BoxFiles::Chat(files))
        }
        _ => detached(s, id),
    };
    if held.has_only_words() { sent } else { Unsent { words: sent.words, ..held } }
}

/// A message sent from a chat the person has left, until its answer comes.
fn detached<'a>(s: &'a App, chat_id: &'a str) -> Unsent<'a> {
    match s.detached_sends.get(chat_id) {
        Some(sent) => Unsent::new(s, chat_id, &sent.submitted_text, BoxFiles::Chat(&sent.attachments)),
        None => Unsent::new(s, chat_id, "", BoxFiles::Chat(&[])),
    }
}

/// The box the person can type in now: a Bot's while its chat is on screen.
fn typed_box(s: &App) -> Unsent<'_> {
    match message_boxes::open_unsent(s).filter(|_| message_boxes::on_screen(s)) {
        Some((id, words, files)) => Unsent::new(s, id, words, BoxFiles::Bot(files)),
        None => open_box(s),
    }
}

/// Every other box that holds something.
fn other_boxes(s: &App) -> impl Iterator<Item = Unsent<'_>> {
    let parked = s.composer_drafts.iter().map(|(id, (edit, files))| {
        let held = Unsent::new(s, id.as_str(), &edit.text, BoxFiles::Chat(files));
        if !edit.text.is_empty() {
            return held;
        }
        let sent = detached(s, id);
        if held.has_only_words() { sent } else { Unsent { words: sent.words, ..held } }
    });
    let on_their_way =
        s.detached_sends.keys().filter(|id| !s.composer_drafts.contains_key(*id)).map(|id| detached(s, id));
    let chats = parked.chain(on_their_way).filter(|other| *other.id != *s.composer_owner);
    let bots = s.bots_ui.message_boxes.unsent();
    let bots = bots.map(|(id, words, files)| Unsent::new(s, id, words, BoxFiles::Bot(files)));
    let behind = if message_boxes::on_screen(s) {
        Some(open_box(s))
    } else {
        message_boxes::open_unsent(s).map(|(id, words, files)| Unsent::new(s, id, words, BoxFiles::Bot(files)))
    };
    // A box that was opened and left again before its files were read holds nothing else.
    let saves = s.kernel.slots.peek(&SAVES);
    let unread = saves.into_iter().flat_map(|saves| saves.waiting.keys()).filter(|id| {
        !s.composer_drafts.contains_key(*id)
            && !s.detached_sends.contains_key(*id)
            && **id != s.composer_owner
            && !s.bots_ui.message_boxes.holds(id)
            && message_boxes::open_unsent(s).is_none_or(|(open, ..)| open != **id)
    });
    let unread = unread.map(|id| Unsent::new(s, id.as_str(), "", BoxFiles::Chat(&[])));
    chats
        .chain(bots)
        .chain(behind)
        .chain(unread)
        .filter(|other| !other.id.is_empty() && !other.is_empty() && !s.is_chat_deleted(&other.id))
}

/// The workspace of a chat that has no record yet.
fn draft_workspace(s: &App, id: &str) -> Option<String> {
    if let Some(workspace) = s.draft_workspaces.get(id).filter(|workspace| !workspace.is_empty()) {
        return Some(workspace.clone());
    }
    (id == s.draft_id).then(|| s.composer_snap.active_workspace_id.clone().unwrap_or_default())
}

/// Everything unsent now. A file that was handed to the writer before is not copied again.
fn unsent(s: &App) -> Drafts {
    let asked = s.kernel.slots.peek(&SAVES).map(|saves| &saves.asked);
    std::iter::once(typed_box(s))
        .filter(|open| !open.id.is_empty() && !open.is_empty() && !s.is_chat_deleted(&open.id))
        .chain(other_boxes(s))
        .map(|Unsent { id, words, files, waiting }| {
            let workspace = draft_workspace(s, &id);
            let no_workspace = s.workspaces.iter().any(|w| w.no_workspace && Some(&w.id) == workspace.as_ref());
            let temporary = s.draft_is_temporary(&id);
            let known = asked.and_then(|asked| asked.get(&*id)).map_or(&[][..], |saved| &saved.files);
            let files = waiting.iter().cloned().chain(files.keep(known)).collect();
            let saved = Saved { text: words.to_owned(), workspace, no_workspace, temporary, files };
            (id.into_owned(), saved)
        })
        .collect()
}

/// Saves the words that have waited long enough.
fn tick(s: &mut App, tx: &mut Tx) -> bool {
    let arrived = receive_files(s);
    let now = s.now();
    let Some(saves) = s.kernel.slots.peek(&SAVES) else { return false };
    if let Some(on_disk) = saves.writer.take_failure()
        && let Some(saves) = s.kernel.slots.get_mut(&SAVES)
    {
        saves.asked = on_disk;
        saves.retry_at = Some(now + RETRY_AFTER_MS);
    }
    let Some(saves) = s.kernel.slots.peek(&SAVES) else { return false };
    let open = typed_box(s);
    let (owner, words) = (&open.id, open.words);
    let asked = |id: &str| saves.asked.get(id).map_or("", |saved| saved.text.as_str());
    let typed = saves.seen != words;
    let words_differ = !owner.is_empty() && asked(owner) != words;
    let open_differs = !owner.is_empty() && !open.holds_what(saves.asked.get(&**owner));
    // Only words are typed. Everything else is put there by the person or by Aiden at once.
    let mut others_count = 0;
    let mut others_differ = false;
    for other in other_boxes(s) {
        others_count += 1;
        others_differ |= asked(&other.id) != other.words || !other.holds_what(saves.asked.get(&*other.id));
    }
    let asked_others = saves.asked.keys().filter(|id| **id != **owner).count();
    others_differ |= others_count != asked_others;

    if !words_differ && !open_differs && !others_differ {
        let words = typed.then(|| words.to_owned());
        if let Some(saves) = s.kernel.slots.get_mut(&SAVES) {
            saves.timer.clear();
            saves.retry_at = None;
            saves.now = false;
            if let Some(words) = words {
                saves.seen = words;
            }
        }
        return arrived;
    }
    if let Some(retry_at) = saves.retry_at {
        if now < retry_at {
            tx.wake_after(Duration::from_millis(retry_at.abs_diff(now)));
        } else {
            save(s);
        }
        return arrived;
    }
    let now = now as f64;
    let mut timer = saves.timer;
    if words_differ && (typed || timer.due_at().is_none()) {
        timer.typed(now);
    }
    if others_differ || open_differs || saves.now || words.is_empty() || timer.is_due(now) {
        save(s);
        return arrived;
    }
    let wait = timer.due_at().map_or(0.0, |due| due - now).max(1.0);
    tx.wake_after(Duration::from_millis(wait as u64));
    let words = typed.then(|| words.to_owned());
    if let Some(saves) = s.kernel.slots.get_mut(&SAVES) {
        saves.timer = timer;
        if let Some(words) = words {
            saves.seen = words;
        }
    }
    arrived
}

/// Something was put into the open box that nobody can type again: the next look saves it.
pub(crate) fn save_soon(s: &mut App) {
    if let Some(saves) = s.kernel.slots.get_mut(&SAVES) {
        saves.now = true;
    }
}

/// Drops the files that wait for a chat that is `gone`.
pub(super) fn forget_waiting(s: &mut App, gone: impl Fn(&str) -> bool) {
    if let Some(saves) = s.kernel.slots.get_mut(&SAVES) {
        saves.waiting.retain(|owner, _| !gone(owner));
    }
}

/// Gives the message boxes their files, once they are read. True when one came.
fn receive_files(s: &mut App) -> bool {
    let Some(arrived) = s.kernel.slots.peek(&SAVES).map(|saves| saves.arrivals.take()) else { return false };
    let any = !arrived.is_empty();
    for draft_files::Arrival { owner, files, unread } in arrived {
        let Some(saves) = s.kernel.slots.get_mut(&SAVES) else { continue };
        let was_waiting = saves.waiting.remove(&owner).is_some();
        if was_waiting && !unread.is_empty() {
            saves.waiting.insert(owner.clone(), unread);
        }
        if !was_waiting || s.is_chat_deleted(&owner) {
            continue;
        }
        if owner.starts_with(message_boxes::BOT_DRAFT) {
            message_boxes::receive_files(s, &owner, files.iter().filter_map(draft_files::bot_file).collect());
            continue;
        }
        let files = files.into_iter().filter_map(|file| aiden_json::from_value(file).ok()).collect();
        s.return_files(&owner, files);
    }
    any
}

fn drafts_path(s: &App) -> PathBuf {
    let path = s.paths.user_data.join(DRAFTS_FILE);
    crate::write_guard::check(&path, &s.paths);
    path
}

/// Hands every unsent draft to the writer.
fn save(s: &mut App) {
    let unsent = unsent(s);
    let seen = typed_box(s).words.to_owned();
    let path = drafts_path(s);
    let ui = s.services.ui.clone();
    let Some(saves) = s.kernel.slots.get_mut(&SAVES) else { return };
    saves.timer.clear();
    saves.retry_at = None;
    saves.now = false;
    saves.seen = seen;
    if saves.asked != unsent {
        saves.asked.clone_from(&unsent);
        // The words are still in the box: the poll tries again after a while.
        saves.writer.save(path, unsent, move || ui.wake());
    }
}

/// Quitting (`flushComposerDrafts`): the words nobody sent, and a last try at the ones that could
/// not be saved before.
pub(crate) fn save_on_quit(s: &mut App) -> Option<TeardownWork> {
    s.bots_ui.remote_drafts.flush_all();
    let unsent = unsent(s);
    let path = drafts_path(s);
    let writer = s.kernel.slots.peek(&SAVES)?.writer.clone();
    Some(Box::new(move || writer.finish(&path, unsent)))
}

fn to_json(drafts: &Drafts) -> Object {
    let mut out = Object::new();
    for (id, Saved { text, workspace, no_workspace, temporary, files }) in drafts {
        let mut draft = Object::new();
        draft.insert("text".to_owned(), Value::from(text.as_str()));
        if let Some(workspace) = workspace {
            draft.insert("workspaceId".to_owned(), Value::from(workspace.as_str()));
        }
        if *no_workspace {
            draft.insert("noWorkspace".to_owned(), Value::Bool(true));
        }
        if *temporary {
            draft.insert("temporary".to_owned(), Value::Bool(true));
        }
        let files: Vec<Value> = files.iter().filter_map(KeptFile::to_json).collect();
        if !files.is_empty() {
            draft.insert("files".to_owned(), Value::Array(files));
        }
        out.insert(id.clone(), Value::Object(draft));
    }
    out
}

fn from_json(drafts: &Object) -> Drafts {
    let saved = |draft: &Value| Saved {
        text: draft.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
        workspace: draft.get("workspaceId").and_then(Value::as_str).map(str::to_owned),
        no_workspace: draft.get("noWorkspace").and_then(Value::as_bool) == Some(true),
        temporary: draft.get("temporary").and_then(Value::as_bool) == Some(true),
        files: draft
            .get("files")
            .and_then(Value::as_array)
            .map(|files| files.iter().filter_map(KeptFile::from_json).collect())
            .unwrap_or_default(),
    };
    drafts.iter().map(|(id, draft)| (id.clone(), saved(draft))).collect()
}

/// Whether the workspaces in memory are the ones on disk. A list that could not be read says
/// nothing about which workspaces are gone.
fn workspaces_were_read(s: &App) -> bool {
    let local = &s.services.stores.local;
    local.load().is_ok()
        && matches!(local.loaded_from_corrupt_file(), Ok(false))
        && matches!(local.loaded_from_unsafe_file(), Ok(false))
}

/// Launch: the words each chat was left with, the first time in Electron. Those of a chat or
/// workspace that is gone are dropped, and leave this app's file with the next save.
pub(crate) fn restore(s: &mut App) {
    let path = s.paths.user_data.join(DRAFTS_FILE);
    if crate::launch::electron_data::never_written(&path) {
        let typed = crate::launch::electron_data::unsent_messages(&s.paths.user_data);
        // Nothing is on disk here yet, so the first look at the boxes saves them.
        put_back(s, &typed.into_iter().map(|(id, text)| (id, Saved { text, ..Saved::default() })).collect());
        return;
    }
    let Ok(saved) = aiden_fs::read_regular_utf8_file(&path) else { return };
    let Some(saved) = aiden_json::parse(&saved).ok().as_ref().and_then(Value::as_object).map(from_json) else {
        eprintln!("aiden: the unsent text saved on this computer could not be read");
        return;
    };
    put_back(s, &saved);
    if let Some(saves) = s.kernel.slots.get_mut(&SAVES) {
        saves.writer.lock().on_disk.clone_from(&saved);
        saves.asked = saved;
    }
}

/// Gives each chat that is still there its words.
fn put_back(s: &mut App, saved: &Drafts) {
    let workspaces_were_read = workspaces_were_read(s);
    let mut waiting = BTreeMap::new();
    let mut saved = saved.clone();
    for saved in saved.values_mut() {
        saved.files.retain(|file| !file.is_of_grabbed_element());
    }
    for (id, saved) in saved.iter().filter(|(_, saved)| !saved.is_empty()) {
        let Saved { text, workspace, no_workspace, temporary, files } = saved;
        if let Some(bot_id) = id.strip_prefix(message_boxes::BOT_DRAFT) {
            // Bots that can't be read now say nothing about which of them are gone.
            if !matches!(s.services.bots.runtime.bot_store.get(bot_id), Ok(None)) {
                s.bots_ui.message_boxes.restore(id, text);
                if !files.is_empty() {
                    waiting.insert(id.clone(), files.clone());
                }
            }
            continue;
        }
        // A chat on another computer has no record here: its words go when it is deleted or its
        // computer is forgotten.
        let has_chat = is_remote_owner(id) || !matches!(s.services.chats.get_meta(id), Ok(None));
        let known = |s: &App, workspace: &str| s.workspaces.iter().any(|known| known.id == workspace);
        let mut workspace = workspace.clone().filter(|_| !has_chat);
        if let Some(gone) = workspace.as_mut()
            && *no_workspace
            && workspaces_were_read
            && !known(s, gone)
            && let Ok(home) = crate::workspaces::no_workspace_home_or_new(s)
        {
            *gone = home;
        }
        let kept = has_chat || workspace.as_ref().is_some_and(|workspace| !workspaces_were_read || known(s, workspace));
        if !kept {
            continue;
        }
        if let Some(workspace) = workspace {
            s.draft_workspaces.insert(id.clone(), workspace.clone());
            if *temporary {
                let options =
                    CreateDraftOptions { id: Some(id.clone()), ephemeral: true, ..CreateDraftOptions::default() };
                if s.shell_cores.drafts.create(&workspace, options).is_ok() {
                    s.shell_cores.drafts.set_has_content(id, true);
                }
            }
        }
        let mut edit = rune::TextEdit::new(text);
        edit.set_caret(text.len());
        s.composer_drafts.insert(id.clone(), (edit, Vec::new()));
        if !files.is_empty() {
            waiting.insert(id.clone(), files.clone());
        }
    }
    if waiting.is_empty() {
        return;
    }
    let (drafts, ui) = (s.paths.user_data.join(DRAFTS_FILE), s.services.ui.clone());
    if let Some(saves) = s.kernel.slots.get_mut(&SAVES) {
        saves.waiting.clone_from(&waiting);
        saves.arrivals.read(&drafts, waiting, move || ui.wake());
    }
}

/// Launch: a window that opens on an empty new chat shows the one left unfinished in the same
/// workspace instead.
pub(crate) fn resume_new_chat(s: &mut App) {
    if s.open_chat_id().is_some() || !matches!(s.route(), aiden_shell_core::route::Route::Home) {
        return;
    }
    let active = s.composer_snap.active_workspace_id.as_deref();
    let left = s.draft_workspaces.iter().filter(|(_, workspace)| Some(workspace.as_str()) == active);
    if let Some(id) = left.map(|(id, _)| id.clone()).min() {
        s.draft_id = id;
    }
}

impl App {
    /// Keeps `text` as `chat_id`'s unsent draft (`persistComposerDraft`): typing in a history
    /// recall or a queued-edit close leaves the draft store in step with the composer.
    pub(crate) fn remember_draft(&mut self, chat_id: &str, text: &str) {
        let attachments = self.composer.attachments.clone();
        if chat_id == self.composer_owner {
            self.composer_drafts.insert(chat_id.to_owned(), (rune::TextEdit::new(text), attachments));
        }
    }

    /// `restoreUnsentMessage`: words and files that were not sent go to `chat_id`'s message box,
    /// below what stands there, or to its draft while another chat is open.
    pub(crate) fn restore_unsent(&mut self, chat_id: &str, text: &str, attachments: Vec<aiden_protocol::Attachment>) {
        if text.trim().is_empty() && attachments.is_empty() {
            return;
        }
        if self.composer_owner == chat_id {
            let delivery = aiden_composer_core::draft_store::DraftDelivery::Restored {
                text: text.to_owned(),
                attachments,
                grabbed_elements: None,
                chips: Default::default(),
            };
            crate::turns::queue::deliver_draft(self, delivery);
            return;
        }
        let (edit, files) = self.composer_drafts.entry(chat_id.to_owned()).or_default();
        let text = aiden_composer_core::draft_store::merge_restored_guidance(&edit.text, &[text.to_owned()]);
        *edit = rune::TextEdit::new(&text);
        edit.set_caret(text.len());
        files.extend(attachments);
    }

    /// `<Composer key={chatId}>`: each chat keeps its own unsent text and attachments, so a
    /// draft never follows the person into another chat and comes back when they return.
    pub(crate) fn key_composer_to_chat(&mut self) {
        let owner = draft_owner(self);
        if owner == self.composer_owner {
            return;
        }
        crate::dictation::leave_chat::drop_composer(self);
        let focused = self.composer.edit.focused;
        // Guidance on its way belongs to the chat it was sent from, so the next chat can send.
        if let Some(sent) = aiden_feature_composer::detach_pending_send(self) {
            // A message to another computer is known by its chat there, not by this window's draft.
            let remote = is_remote_owner(&self.composer_owner);
            let from = if remote { self.composer_owner.clone() } else { sent.chat_id.clone() };
            self.detached_sends.insert(from, sent);
        }
        self.composer.part_dictation_draft();
        // A message that was only being looked at is nobody's draft, in this chat or the next.
        aiden_feature_composer::close_history_for_external_update(self);
        let edit = std::mem::take(&mut self.composer.edit);
        let attachments = std::mem::take(&mut self.composer.attachments);
        let previous = std::mem::replace(&mut self.composer_owner, owner.clone());
        // NOTE O-browser5a: grabbed browser elements stay with their chat's draft, in memory only.
        crate::browser_grab::key_grabbed_to_chat(self, &previous, &owner);
        // A deleted chat's words go with it.
        let kept = !previous.is_empty() && !self.is_chat_deleted(&previous);
        let has_chips = !self.composer.chips.is_empty();
        super::chips::key_to_chat(self, &previous, &owner, kept);
        if kept && (has_chips || !edit.text.is_empty() || !attachments.is_empty()) {
            self.composer_drafts.insert(previous, (edit, attachments));
        } else {
            // Left empty: words remembered for it earlier do not come back.
            self.composer_drafts.remove(&previous);
        }
        if let Some((edit, attachments)) = self.composer_drafts.remove(&owner) {
            self.composer.edit = edit;
            self.composer.attachments = attachments;
        }
        self.composer.edit.focused = focused;
        self.composer.send_error = None;
        // Files still being picked were for the chat the person left.
        self.composer.attach_op.cancel();
        self.composer.client_send_blocked_reason = None;
    }

    /// The answer to guidance sent from a chat the person has since left. Refused text returns to
    /// that chat's composer, above anything typed there since.
    pub(crate) fn settle_detached_send(&mut self, chat_id: &str, refused: bool) {
        let Some(sent) = self.detached_sends.remove(chat_id) else { return };
        if refused {
            self.return_to_draft(chat_id, &sent.submitted_text, sent.was_command);
            super::chips::give_back(self, chat_id, &sent.chips);
            self.return_files(chat_id, sent.attachments);
            self.return_grabbed_elements(chat_id, &sent.grabbed_elements);
        }
    }

    /// Grabbed elements that were sent and refused, after their pictures ([`Self::return_files`]).
    fn return_grabbed_elements(&mut self, chat_id: &str, sent: &[GrabbedElementContextV1]) {
        if sent.is_empty() {
            return;
        }
        let (elements, files) = if self.composer_owner == chat_id {
            (&mut self.composer.grabbed_elements, &mut self.composer.attachments)
        } else {
            let elements = self.browser.grab.composer_drafts.entry(chat_id.to_owned()).or_default();
            (elements, &mut self.composer_drafts.entry(chat_id.to_owned()).or_default().1)
        };
        aiden_feature_composer::grab::give_back_grabbed_elements(sent, elements, files);
    }

    /// Files that were sent and refused go before the ones added since.
    fn return_files(&mut self, chat_id: &str, mut sent: Vec<aiden_protocol::Attachment>) {
        if sent.is_empty() {
            return;
        }
        let held = if self.composer_owner == chat_id {
            &mut self.composer.attachments
        } else {
            &mut self.composer_drafts.entry(chat_id.to_owned()).or_default().1
        };
        sent.append(held);
        *held = sent;
    }

    /// Puts words that were sent and refused back in `chat_id`'s composer, above anything typed
    /// there since, or in that chat's draft while another chat is open (`failedSendDraft`). They are
    /// still the person's only when they ran as a command (`was_command`), and nobody else's text
    /// stands there now.
    pub(crate) fn return_to_draft(&mut self, chat_id: &str, sent: &str, was_command: bool) {
        let edit = if self.composer_owner == chat_id {
            aiden_feature_composer::close_history_for_external_update(self);
            &mut self.composer.edit
        } else {
            &mut self.composer_drafts.entry(chat_id.to_owned()).or_default().0
        };
        let focused = edit.focused;
        let typed = was_command && self.composer.typed.is_typed(edit);
        let text = aiden_slash::core::failed_send_draft(sent, &edit.text);
        *edit = rune::TextEdit::new(&text);
        edit.set_caret(text.len());
        edit.focused = focused;
        if typed {
            self.composer.typed.keep(edit);
        }
        save_soon(self);
    }

    /// `restoreUndeliveredGuidance(chatId, guidance)`: guidance the reply ended without reading
    /// returns to its chat's composer, or to that chat's draft while another chat is open.
    pub(crate) fn restore_undelivered_guidance(&mut self, chat_id: &str, guidance: &[String]) {
        if guidance.is_empty() {
            return;
        }
        if self.composer_owner == chat_id {
            let delivery = aiden_composer_core::draft_store::DraftDelivery::Guidance(guidance.to_vec());
            crate::turns::queue::deliver_draft(self, delivery);
            return;
        }
        let held = super::chips::kept_for(self, chat_id).cloned().unwrap_or_default();
        let (words, chips) = aiden_composer_core::draft_store::guidance_without_chips(guidance, &held);
        super::chips::give_back(self, chat_id, &chips);
        let edit = &mut self.composer_drafts.entry(chat_id.to_owned()).or_default().0;
        let text = aiden_composer_core::draft_store::merge_restored_guidance(&edit.text, &words);
        *edit = rune::TextEdit::new(&text);
        edit.set_caret(text.len());
    }
}
