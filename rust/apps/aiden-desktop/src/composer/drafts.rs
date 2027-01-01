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
//! Attachments, skills, review comments, quotes and grabbed page elements stay in memory only, as in Electron. A new chat's
//! words come back too, as the sidebar's draft row: Electron keeps them on disk but gives every
//! launch a new draft, so nobody sees them again.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_composer_core::draft_store::DraftTimer;
use aiden_feature_voice::composer_dictation::ComposerDictationPhase;
use aiden_json::{Object, Value};
use aiden_kernel::{Feature, KernelBuilder, KernelError, Phase, Slot, Stage, TeardownWork};
use aiden_shell_core::drafts::CreateDraftOptions;
use rune::Tx;

use crate::app::App;
use crate::bots::message_boxes;
use crate::remote_chat::background::{draft_owner, is_remote_owner};

/// The saved drafts, in the user data folder: an object of chat id to its draft.
pub const DRAFTS_FILE: &str = "rust-composer-drafts.json";
/// How long after a save that failed the next one is tried.
const RETRY_AFTER_MS: i64 = 5_000;

/// One chat's saved words.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Saved {
    text: String,
    /// A new chat has no record of its own yet: this is the workspace it was started in.
    workspace: Option<String>,
    /// The workspace is a hidden No workspace one, which a launch removes while no chat uses it.
    no_workspace: bool,
    /// It is sent as a Temporary chat.
    temporary: bool,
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
    writer: Writer,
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

    fn write(&self, path: &Path, drafts: Drafts) -> bool {
        let result = crate::ui_state::write_at(path, to_json(&drafts));
        let mut writes = self.lock();
        match result {
            Ok(()) => {
                writes.on_disk = drafts;
                writes.failed = false;
                true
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

/// The open chat's unsent words: what the box holds, or, while an earlier message is only being
/// looked at or dictation shows words it may still change, what it held before; a message still on
/// its way counts until it is taken.
fn open_words(s: &App) -> &str {
    let composer = &s.composer;
    let typed = if composer.history.open {
        &composer.history.saved_draft
    } else if s.composer_dictation.phase != ComposerDictationPhase::Idle && crate::dictation::fills_composer(s) {
        &s.composer_dictation.base_draft
    } else {
        &composer.edit.text
    };
    if !typed.is_empty() {
        return typed;
    }
    let sending = composer.pending_send.as_ref().map(|sent| (&sent.chat_id, &sent.raw_text));
    let saving = composer.pending_comment_save.as_ref().map(|sent| (&sent.chat_id, &sent.raw_text));
    match sending.or(saving) {
        // A message to another computer is known by this window's draft until its chat is left.
        Some((chat_id, text)) if *chat_id == s.composer_owner || is_remote_owner(&s.composer_owner) => text,
        _ => detached_words(s, &s.composer_owner),
    }
}

/// Guidance sent from a chat the person has left, until its answer comes.
fn detached_words<'a>(s: &'a App, chat_id: &str) -> &'a str {
    s.detached_sends.get(chat_id).map_or("", |sent| &sent.submitted_text)
}

/// The box the person can type in now, and its unsent words: a Bot's while its chat is on screen.
fn typed_box(s: &App) -> (Cow<'_, str>, &str) {
    match message_boxes::open_words(s).filter(|_| message_boxes::on_screen(s)) {
        Some((id, words)) => (id.into(), words),
        None => (s.composer_owner.as_str().into(), open_words(s)),
    }
}

/// The words waiting in every other box.
fn other_words(s: &App) -> impl Iterator<Item = (Cow<'_, str>, &str)> {
    let parked = s.composer_drafts.iter().map(|(id, (edit, _))| {
        (id.as_str(), if edit.text.is_empty() { detached_words(s, id) } else { edit.text.as_str() })
    });
    let on_their_way = s
        .detached_sends
        .iter()
        .filter(|(id, _)| !s.composer_drafts.contains_key(*id))
        .map(|(id, sent)| (id.as_str(), sent.submitted_text.as_str()));
    let chats = parked.chain(on_their_way).filter(|(id, _)| *id != s.composer_owner);
    let bots = s.bots_ui.message_boxes.words();
    let waiting = if message_boxes::on_screen(s) {
        Some((s.composer_owner.as_str().into(), open_words(s)))
    } else {
        message_boxes::open_words(s).map(|(id, words)| (id.into(), words))
    };
    chats
        .chain(bots)
        .map(|(id, words)| (Cow::from(id), words))
        .chain(waiting)
        .filter(|(id, words)| !id.is_empty() && !words.is_empty() && !s.is_chat_deleted(id))
}

/// The workspace of a chat that has no record yet.
fn draft_workspace(s: &App, id: &str) -> Option<String> {
    if let Some(workspace) = s.draft_workspaces.get(id).filter(|workspace| !workspace.is_empty()) {
        return Some(workspace.clone());
    }
    (id == s.draft_id).then(|| s.composer_snap.active_workspace_id.clone().unwrap_or_default())
}

/// Everything unsent now.
fn unsent(s: &App) -> Drafts {
    std::iter::once(typed_box(s))
        .filter(|(id, text)| !id.is_empty() && !text.is_empty() && !s.is_chat_deleted(id))
        .chain(other_words(s))
        .map(|(id, text)| {
            let workspace = draft_workspace(s, &id);
            let no_workspace = s.workspaces.iter().any(|w| w.no_workspace && Some(&w.id) == workspace.as_ref());
            let temporary = s.draft_is_temporary(&id);
            let saved = Saved { text: text.to_owned(), workspace, no_workspace, temporary };
            (id.into_owned(), saved)
        })
        .collect()
}

/// Saves the words that have waited long enough.
fn tick(s: &mut App, tx: &mut Tx) -> bool {
    let now = s.now();
    let Some(saves) = s.kernel.slots.peek(&SAVES) else { return false };
    if let Some(on_disk) = saves.writer.take_failure()
        && let Some(saves) = s.kernel.slots.get_mut(&SAVES)
    {
        saves.asked = on_disk;
        saves.retry_at = Some(now + RETRY_AFTER_MS);
    }
    let Some(saves) = s.kernel.slots.peek(&SAVES) else { return false };
    let (owner, words) = typed_box(s);
    let asked = |id: &str| saves.asked.get(id).map_or("", |saved| saved.text.as_str());
    let typed = saves.seen != words;
    let open_differs = !owner.is_empty() && asked(&owner) != words;
    // Other boxes' words change only when the person or Aiden puts them there, never by typing.
    let mut others_count = 0;
    let mut others_differ = false;
    for (id, text) in other_words(s) {
        others_count += 1;
        others_differ |= asked(&id) != text;
    }
    let asked_others = saves.asked.keys().filter(|id| **id != *owner).count();
    others_differ |= others_count != asked_others;

    if !open_differs && !others_differ {
        let words = typed.then(|| words.to_owned());
        if let Some(saves) = s.kernel.slots.get_mut(&SAVES) {
            saves.timer.clear();
            saves.retry_at = None;
            if let Some(words) = words {
                saves.seen = words;
            }
        }
        return false;
    }
    if let Some(retry_at) = saves.retry_at {
        if now < retry_at {
            tx.wake_after(Duration::from_millis(retry_at.abs_diff(now)));
        } else {
            save(s);
        }
        return false;
    }
    let now = now as f64;
    let mut timer = saves.timer;
    if open_differs && (typed || timer.due_at().is_none()) {
        timer.typed(now);
    }
    if others_differ || words.is_empty() || timer.is_due(now) {
        save(s);
        return false;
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
    false
}

fn drafts_path(s: &App) -> PathBuf {
    let path = s.paths.user_data.join(DRAFTS_FILE);
    crate::write_guard::check(&path, &s.paths);
    path
}

/// Hands every unsent draft to the writer.
fn save(s: &mut App) {
    let unsent = unsent(s);
    let seen = typed_box(s).1.to_owned();
    let path = drafts_path(s);
    let ui = s.services.ui.clone();
    let Some(saves) = s.kernel.slots.get_mut(&SAVES) else { return };
    saves.timer.clear();
    saves.retry_at = None;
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
    let unsent = unsent(s);
    let path = drafts_path(s);
    let writer = s.kernel.slots.peek(&SAVES)?.writer.clone();
    Some(Box::new(move || writer.finish(&path, unsent)))
}

fn to_json(drafts: &Drafts) -> Object {
    let mut out = Object::new();
    for (id, Saved { text, workspace, no_workspace, temporary }) in drafts {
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
    for (id, Saved { text, workspace, no_workspace, temporary }) in saved {
        if let Some(bot_id) = id.strip_prefix(message_boxes::BOT_DRAFT) {
            // Bots that can't be read now say nothing about which of them are gone.
            if !text.is_empty() && !matches!(s.services.bots.runtime.bot_store.get(bot_id), Ok(None)) {
                s.bots_ui.message_boxes.restore(id, text);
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
            && !text.is_empty()
            && workspaces_were_read
            && !known(s, gone)
            && let Ok(home) = crate::workspaces::no_workspace_home_or_new(s)
        {
            *gone = home;
        }
        let kept = has_chat || workspace.as_ref().is_some_and(|workspace| !workspaces_were_read || known(s, workspace));
        if text.is_empty() || !kept {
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
        }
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
        let (words, chips) = aiden_composer_core::draft_store::guidance_without_quotes(guidance);
        super::chips::give_back(self, chat_id, &chips);
        let edit = &mut self.composer_drafts.entry(chat_id.to_owned()).or_default().0;
        let text = aiden_composer_core::draft_store::merge_restored_guidance(&edit.text, &words);
        *edit = rune::TextEdit::new(&text);
        edit.set_caret(text.len());
    }
}
