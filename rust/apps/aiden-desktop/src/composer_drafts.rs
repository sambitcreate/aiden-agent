//! What a person typed and did not send. Each chat keeps its own words, in memory while the app
//! runs and on this computer across a quit or a crash (`renderer/lib/composer-draft-store.ts`).
//!
//! Text is saved [when the person pauses](aiden_composer_core::draft_store::DraftTimer), and at once
//! when they leave the chat, clear the box or quit. It lives under [`SAVED_KEY`] in
//! `rust-ui-state.json`. Attachments, skills and grabbed page elements stay in memory only, as in
//! Electron. A new chat's words come back too, as the sidebar's draft row: Electron keeps them on
//! disk but gives every launch a new draft, so nobody sees them again.

use std::collections::BTreeMap;
use std::time::Duration;

use aiden_composer_core::draft_store::DraftTimer;
use aiden_json::{Object, Value};
use aiden_kernel::{Feature, KernelBuilder, KernelError, Phase, Slot, Stage};
use rune::Tx;

use crate::app::App;

/// Where the saved drafts live in `rust-ui-state.json`: an object of chat id to its draft.
pub const SAVED_KEY: &str = "aiden-agent.composer-drafts";

/// One chat's saved words.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Saved {
    text: String,
    /// A new chat has no record of its own yet: this is the workspace it was started in.
    workspace: Option<String>,
}

/// What is on disk, and what waits to be written.
#[derive(Debug, Default)]
struct Saves {
    written: BTreeMap<String, Saved>,
    /// The open chat's words when they were last looked at.
    seen: String,
    timer: DraftTimer,
}

static SAVES: Slot<Saves> = Slot::new_untracked_mut();

/// Saves the drafts while the app runs.
pub struct ComposerDrafts;

impl Feature<App> for ComposerDrafts {
    fn id(&self) -> &'static str {
        "composer-drafts"
    }
    fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
        builder.register_slot(&SAVES)?;
        builder.add_stage(Stage::new("composer.save-drafts", Phase::React, tick))?;
        Ok(())
    }
}

/// The open chat's unsent words: what the box holds, or, while an earlier message is only being
/// looked at, what it held before; a message still on its way counts until it is taken.
fn open_words(s: &App) -> &str {
    let composer = &s.composer;
    let typed = if composer.history.open { &composer.history.saved_draft } else { &composer.edit.text };
    if !typed.is_empty() {
        return typed;
    }
    let sending = composer.pending_send.as_ref().map(|sent| (&sent.chat_id, &sent.raw_text));
    let saving = composer.pending_comment_save.as_ref().map(|sent| (&sent.chat_id, &sent.raw_text));
    match sending.or(saving) {
        Some((chat_id, text)) if *chat_id == s.composer_owner => text,
        _ => detached_words(s, &s.composer_owner),
    }
}

/// Guidance sent from a chat the person has left, until its answer comes.
fn detached_words<'a>(s: &'a App, chat_id: &str) -> &'a str {
    s.detached_sends.get(chat_id).map_or("", |sent| &sent.submitted_text)
}

/// The words waiting in the other chats.
fn other_words(s: &App) -> impl Iterator<Item = (&str, &str)> {
    let parked = s.composer_drafts.iter().map(|(id, (edit, _))| {
        (id.as_str(), if edit.text.is_empty() { detached_words(s, id) } else { edit.text.as_str() })
    });
    let on_their_way = s
        .detached_sends
        .iter()
        .filter(|(id, _)| !s.composer_drafts.contains_key(*id))
        .map(|(id, sent)| (id.as_str(), sent.submitted_text.as_str()));
    parked.chain(on_their_way).filter(|(id, text)| *id != s.composer_owner && !text.is_empty())
}

/// The workspace of a chat that has no record yet.
fn draft_workspace(s: &App, id: &str) -> Option<String> {
    if let Some(workspace) = s.draft_workspaces.get(id).filter(|workspace| !workspace.is_empty()) {
        return Some(workspace.clone());
    }
    (id == s.draft_id).then(|| s.composer_snap.active_workspace_id.clone().unwrap_or_default())
}

/// Everything unsent now.
fn unsent(s: &App) -> BTreeMap<String, Saved> {
    let open = Some((s.composer_owner.as_str(), open_words(s)));
    open.into_iter()
        .chain(other_words(s))
        .filter(|(id, text)| !id.is_empty() && !text.is_empty() && !s.is_chat_deleted(id))
        .map(|(id, text)| (id.to_owned(), Saved { text: text.to_owned(), workspace: draft_workspace(s, id) }))
        .collect()
}

/// Saves the words that have waited long enough.
fn tick(s: &mut App, tx: &mut Tx) -> bool {
    let now = s.now() as f64;
    let Some(saves) = s.kernel.slots.peek(&SAVES) else { return false };
    let owner = &s.composer_owner;
    let words = open_words(s);
    let on_disk = |id: &str| saves.written.get(id).map_or("", |saved| saved.text.as_str());
    let typed = saves.seen != words;
    let open_differs = !owner.is_empty() && on_disk(owner) != words;
    // Other chats' words change only when the person or Aiden puts them there, never by typing.
    let others = other_words(s).filter(|(id, _)| !s.is_chat_deleted(id));
    let mut others_count = 0;
    let mut others_differ = false;
    for (id, text) in others {
        others_count += 1;
        others_differ |= on_disk(id) != text;
    }
    let written_others = saves.written.keys().filter(|id| *id != owner).count();
    others_differ |= others_count != written_others;

    if !open_differs && !others_differ {
        let words = typed.then(|| words.to_owned());
        if let Some(saves) = s.kernel.slots.get_mut(&SAVES) {
            saves.timer.clear();
            if let Some(words) = words {
                saves.seen = words;
            }
        }
        return false;
    }
    let mut timer = saves.timer;
    if open_differs && (typed || timer.due_at().is_none()) {
        timer.typed(now);
    }
    if others_differ || words.is_empty() || timer.is_due(now) {
        save_now(s);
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

/// Writes every unsent draft now (`flushComposerDrafts`): the poll's timer, and quitting.
pub(crate) fn save_now(s: &mut App) {
    let unsent = unsent(s);
    let seen = open_words(s).to_owned();
    let Some(saves) = s.kernel.slots.get_mut(&SAVES) else { return };
    saves.timer.clear();
    saves.seen = seen;
    if saves.written == unsent {
        return;
    }
    saves.written.clone_from(&unsent);
    let mut state = crate::ui_state::load(s);
    if unsent.is_empty() {
        state.remove(SAVED_KEY);
    } else {
        state.insert(SAVED_KEY.to_owned(), Value::Object(to_json(unsent)));
    }
    if !crate::ui_state::try_replace(s, state) {
        // The words are still in the box, and the next change tries again.
        eprintln!("aiden: unsent text could not be saved on this computer");
    }
}

fn to_json(drafts: BTreeMap<String, Saved>) -> Object {
    let mut out = Object::new();
    for (id, Saved { text, workspace }) in drafts {
        let mut draft = Object::new();
        draft.insert("text".to_owned(), Value::from(text));
        if let Some(workspace) = workspace {
            draft.insert("workspaceId".to_owned(), Value::from(workspace));
        }
        out.insert(id, Value::Object(draft));
    }
    out
}

/// Launch: the words each chat was left with. Those of a chat or workspace that is gone are
/// dropped, and leave the disk with the next save.
pub(crate) fn restore(s: &mut App) {
    let state = crate::ui_state::load(s);
    let Some(drafts) = state.get(SAVED_KEY).and_then(Value::as_object) else { return };
    let mut written = BTreeMap::new();
    for (id, draft) in drafts {
        let text = draft.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
        let workspace = draft.get("workspaceId").and_then(Value::as_str).map(str::to_owned);
        written.insert(id.clone(), Saved { text: text.clone(), workspace: workspace.clone() });
        let sent = !matches!(s.services.chats.get_meta(id), Ok(None));
        let kept = match &workspace {
            Some(workspace) => sent || s.workspaces.iter().any(|w| w.id == *workspace),
            None => sent,
        };
        if text.is_empty() || !kept {
            continue;
        }
        if let Some(workspace) = workspace.filter(|_| !sent) {
            s.draft_workspaces.insert(id.clone(), workspace);
        }
        let mut edit = rune::TextEdit::new(&text);
        edit.set_caret(text.len());
        s.composer_drafts.insert(id.clone(), (edit, Vec::new()));
    }
    if let Some(saves) = s.kernel.slots.get_mut(&SAVES) {
        saves.written = written;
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

    /// `<Composer key={chatId}>`: each chat keeps its own unsent text and attachments, so a
    /// draft never follows the person into another chat and comes back when they return.
    pub(crate) fn key_composer_to_chat(&mut self) {
        let owner = self.composer_chat_id();
        if owner == self.composer_owner {
            return;
        }
        let focused = self.composer.edit.focused;
        // Guidance on its way belongs to the chat it was sent from, so the next chat can send.
        if let Some(sent) = aiden_feature_composer::detach_pending_send(self) {
            self.detached_sends.insert(sent.chat_id.clone(), sent);
        }
        // A message that was only being looked at is nobody's draft, in this chat or the next.
        aiden_feature_composer::close_history_for_external_update(self);
        let edit = std::mem::take(&mut self.composer.edit);
        let attachments = std::mem::take(&mut self.composer.attachments);
        let previous = std::mem::replace(&mut self.composer_owner, owner.clone());
        // NOTE O-browser5a: grabbed browser elements stay with their chat's draft, in memory only.
        crate::browser_grab::key_grabbed_to_chat(self, &previous, &owner);
        // A deleted chat's words go with it.
        let kept = !previous.is_empty() && !self.is_chat_deleted(&previous);
        if kept && (!edit.text.is_empty() || !attachments.is_empty()) {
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
    }

    /// The answer to guidance sent from a chat the person has since left. Refused text returns to
    /// that chat's composer, above anything typed there since.
    pub(crate) fn settle_detached_send(&mut self, chat_id: &str, refused: bool) {
        let Some(sent) = self.detached_sends.remove(chat_id) else { return };
        if !refused {
            return;
        }
        let edit = if self.composer_owner == chat_id {
            aiden_feature_composer::close_history_for_external_update(self);
            &mut self.composer.edit
        } else {
            &mut self.composer_drafts.entry(chat_id.to_owned()).or_default().0
        };
        let focused = edit.focused;
        let text = aiden_slash::core::failed_send_draft(&sent.submitted_text, &edit.text);
        *edit = rune::TextEdit::new(&text);
        edit.set_caret(text.len());
        edit.focused = focused;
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
        let edit = &mut self.composer_drafts.entry(chat_id.to_owned()).or_default().0;
        let text = aiden_composer_core::draft_store::merge_restored_guidance(&edit.text, guidance);
        *edit = rune::TextEdit::new(&text);
        edit.set_caret(text.len());
    }
}
