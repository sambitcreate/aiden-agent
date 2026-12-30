//! Review → Turn: what one recorded turn of the open chat changed (`TurnDiffPanel`,
//! `review-panel.tsx`), the patch that takes it back, and its rollback. Both act through
//! [`crate::turns::rollback`], as the reply's footer does; the reads run off the UI thread.

use std::sync::Arc;

use aiden_feature_transcript::turn_checkpoint::RollbackStep;
use aiden_git::TurnDiff;
use aiden_shared::turn_checkpoints::RecordedTurnCheckpoint;
use rune::LiveRegion;

use super::*;
use crate::turns::rollback::{Rollback, TurnPlace};

/// How long the copy button says so.
const COPIED_MS: i64 = 2_000;

/// The recorded turns of the open chat, the chosen one and what it changed.
#[derive(Default)]
pub(super) struct TurnPanel {
    /// The workspace and chat all of this belongs to.
    owner: Option<(String, String)>,
    list: Option<Recorded>,
    list_error: Option<String>,
    list_read: Option<Reading>,
    /// The transcript the list was read for: a turn that ended since then may be a new one.
    revision: Option<Revision>,
    /// The list may be older than what Git or the chat has.
    stale: bool,
    /// The turn on screen. It stays while newer ones are recorded.
    shown: Option<String>,
    diff: Option<TurnDiff>,
    diff_error: Option<String>,
    diff_read: Option<Reading>,
    /// Where the rollback of the shown turn stands.
    step: RollbackStep,
    /// Why the reverse patch is not there.
    note: Option<String>,
    copied_at: Option<i64>,
    menu_open: bool,
    menu_highlight: Option<usize>,
}

/// What a read of the turns found.
enum Recorded {
    NotGit,
    /// Oldest first, as they are numbered.
    Turns(Vec<RecordedTurnCheckpoint>),
}

/// How many messages the open chat has, and the last one that kept a checkpoint.
type Revision = (usize, Option<String>);

/// A read on its way. Dropping it stops the read; its answer no longer counts then.
struct Reading {
    id: Arc<()>,
    cancel: CancelToken,
}

impl Reading {
    fn new() -> Self {
        Self { id: Arc::new(()), cancel: CancelToken::new() }
    }

    /// Whether `slot` still waits for the read `id`; then it no longer does.
    fn answered(slot: &mut Option<Self>, id: &Arc<()>) -> bool {
        slot.take_if(|reading| Arc::ptr_eq(&reading.id, id)).is_some()
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl TurnPanel {
    fn turns(&self) -> &[RecordedTurnCheckpoint] {
        match &self.list {
            Some(Recorded::Turns(turns)) => turns,
            Some(Recorded::NotGit) | None => &[],
        }
    }

    /// The shown turn, once the list has it.
    fn turn(&self) -> Option<&RecordedTurnCheckpoint> {
        self.turns().iter().find(|turn| Some(&turn.turn_id) == self.shown.as_ref())
    }

    /// The files the shown turn changed.
    pub(super) fn files(&self) -> &[ReviewEntry] {
        self.diff.as_ref().map(|diff| diff.files.as_slice()).unwrap_or_default()
    }

    /// The turn whose files are listed.
    pub(super) fn listed_turn(&self) -> Option<&str> {
        self.diff.as_ref().and(self.shown.as_deref())
    }
}

/// Starts over: the tab opened afresh.
pub(super) fn reset(s: &mut App) {
    s.git.panel.turn = TurnPanel::default();
}

fn on_screen(s: &App) -> bool {
    visible(s) && s.environment_ui.review_subtab == ReviewSubtab::Turn
}

/// The open chat and the workspace Review reads.
fn owner(s: &App) -> Option<(String, String)> {
    let (workspace_id, ..) = review_folder(s).filter(|(id, ..)| s.workspace_permission_for(id) != "none")?;
    Some((workspace_id, s.open_chat_id()?.to_owned()))
}

fn revision(s: &App) -> Revision {
    let messages = &s.transcript.messages;
    let last = messages.iter().rev().find(|message| message.extra.contains_key("turnCheckpoint"));
    (messages.len(), last.map(|message| message.id.clone()))
}

// ── What the reply's footer and the rollback tell the tab ────────────────────

/// Whether the tab is on screen with `turn_id` of `chat_id`.
pub(crate) fn shows(s: &App, chat_id: &str, turn_id: &str) -> bool {
    let panel = &s.git.panel.turn;
    on_screen(s)
        && s.open_chat_id() == Some(chat_id)
        && panel.owner.as_ref().is_some_and(|(_, chat)| chat == chat_id)
        && panel.shown.as_deref() == Some(turn_id)
}

/// The rollback of the shown turn is at `step`; what was said about the turn before is gone.
pub(crate) fn set_step(s: &mut App, step: RollbackStep) {
    let panel = &mut s.git.panel.turn;
    (panel.step, panel.note) = (step, None);
}

/// Says `note` about the shown turn, the rollback staying where it is.
pub(crate) fn set_note(s: &mut App, note: Option<String>) {
    s.git.panel.turn.note = note;
}

/// The reverse patch of the shown turn is on the clipboard.
pub(crate) fn patch_copied(s: &mut App) {
    s.git.panel.turn.copied_at = Some(s.now());
}

/// Turns of the open chat may have changed: the list is read again once the tab shows.
pub(crate) fn turns_changed(s: &mut App) {
    s.git.panel.turn.stale = true;
}

impl App {
    /// Opens Environment → Review on what `turn_id` of the open chat changed
    /// (`openReview("turn", { turnId })`).
    pub fn git_review_turn(&mut self, turn_id: &str, tx: &mut Tx) {
        self.show_environment_tools(TopBarToolTab::Review, Some(ReviewSubtab::Turn), None, tx);
        if !on_screen(self) {
            return;
        }
        follow_scope(self);
        follow_owner(self);
        turns_changed(self);
        if self.git.panel.turn.shown.as_deref() != Some(turn_id) {
            show(self, Some(turn_id.to_owned()));
        }
    }
}

// ── Reads ────────────────────────────────────────────────────────────────────

/// Another chat or workspace starts over.
fn follow_owner(s: &mut App) -> bool {
    let owner = owner(s);
    if s.git.panel.turn.owner == owner {
        return false;
    }
    s.git.panel.turn = TurnPanel { owner, ..TurnPanel::default() };
    deselect(s);
    true
}

/// Puts another turn on screen: nothing of the one before stays.
fn show(s: &mut App, turn_id: Option<String>) {
    let panel = &mut s.git.panel.turn;
    let TurnPanel { owner, list, list_error, list_read, revision, stale, .. } = std::mem::take(panel);
    *panel = TurnPanel { owner, list, list_error, list_read, revision, stale, shown: turn_id, ..TurnPanel::default() };
    deselect(s);
}

/// Follows the open chat while the tab is on screen, and starts the reads that are due.
pub(super) fn poll(s: &mut App, tx: &mut Tx) -> bool {
    if !on_screen(s) {
        return false;
    }
    let mut changed = follow_owner(s);
    if let Some(at) = s.git.panel.turn.copied_at {
        let left = at + COPIED_MS - s.now();
        if left > 0 {
            tx.wake_after(std::time::Duration::from_millis(left as u64));
        } else {
            s.git.panel.turn.copied_at = None;
            changed = true;
        }
    }
    if s.git.panel.turn.owner.is_none() {
        return changed;
    }
    let now = revision(s);
    let panel = &s.git.panel.turn;
    if panel.list_read.is_none() && (panel.stale || panel.revision.as_ref() != Some(&now)) {
        s.git.panel.turn.revision = Some(now);
        read_list(s);
        changed = true;
    }
    let panel = &s.git.panel.turn;
    if panel.turn().is_some() && panel.diff.is_none() && panel.diff_error.is_none() && panel.diff_read.is_none() {
        read_diff(s);
        changed = true;
    }
    if s.git.panel.diff_id.is_none() && !s.git.panel.turn.files().is_empty() {
        reconcile(s);
        changed = true;
    }
    changed
}

fn read_list(s: &mut App) {
    let Some((workspace_id, chat_id)) = s.git.panel.turn.owner.clone() else { return };
    let (reader, reading) = (Rollback::of(s), Reading::new());
    let (id, cancel) = (Arc::clone(&reading.id), reading.cancel.clone());
    s.git.panel.turn.stale = false;
    s.git.panel.turn.list_read = Some(reading);
    let landing = Arc::clone(&id);
    let work = move || reader.turns(&workspace_id, &chat_id, &cancel);
    if let Err(error) = s.run_apart(work, move |s, turns| land_list(s, &landing, turns)) {
        land_list(s, &id, Err(error));
    }
}

fn land_list(s: &mut App, id: &Arc<()>, turns: Result<Option<Vec<RecordedTurnCheckpoint>>, String>) {
    if !Reading::answered(&mut s.git.panel.turn.list_read, id) {
        return;
    }
    let panel = &mut s.git.panel.turn;
    match turns {
        Ok(turns) => {
            panel.list_error = None;
            panel.list = Some(turns.map_or(Recorded::NotGit, Recorded::Turns));
        }
        Err(error) => {
            // An older list stays only if it has the turn on screen.
            if panel.turn().is_none() {
                panel.list = None;
            }
            panel.list_error = Some(error);
        }
    }
    if panel.list.is_some() && panel.turn().is_none() {
        let newest = panel.turns().last().map(|turn| turn.turn_id.clone());
        show(s, newest);
    }
    s.sync();
}

fn read_diff(s: &mut App) {
    let panel = &s.git.panel.turn;
    let (Some((workspace_id, chat_id)), Some(turn_id)) = (panel.owner.clone(), panel.shown.clone()) else { return };
    let (reader, reading) = (Rollback::of(s), Reading::new());
    let (id, cancel) = (Arc::clone(&reading.id), reading.cancel.clone());
    s.git.panel.turn.diff_error = None;
    s.git.panel.turn.diff_read = Some(reading);
    let landing = Arc::clone(&id);
    let work = move || {
        let mut diff = reader.diff([&workspace_id, &chat_id, &turn_id], None, false, &cancel)?;
        // Only the files and counts are drawn; each file's patch is read by itself.
        diff.patch = String::new();
        Ok(diff)
    };
    if let Err(error) = s.run_apart(work, move |s, diff| land_diff(s, &landing, diff)) {
        land_diff(s, &id, Err(error));
    }
}

fn land_diff(s: &mut App, id: &Arc<()>, diff: Result<TurnDiff, String>) {
    if !Reading::answered(&mut s.git.panel.turn.diff_read, id) {
        return;
    }
    match diff {
        Ok(diff) => s.git.panel.turn.diff = Some(diff),
        Err(error) => s.git.panel.turn.diff_error = Some(error),
    }
    if on_screen(s) {
        reconcile(s);
    }
    s.sync();
}

/// Reads the diff of one listed file of the shown turn.
pub(super) fn load_file_diff(s: &mut App, path: String) {
    let panel = &s.git.panel.turn;
    let (Some((workspace_id, chat_id)), Some(turn_id)) = (panel.owner.clone(), panel.shown.clone()) else { return };
    let reader = Rollback::of(s);
    diff_read::start(s, move |cancel| reader.file_diff([&workspace_id, &chat_id, &turn_id], &path, cancel));
}

// ── Drawing ──────────────────────────────────────────────────────────────────

pub(super) fn body(s: &App) -> El {
    let (p, t, _) = kit(s);
    match access(s) {
        Access::NoFolder => {
            let note = "Attach a Git folder to inspect per-turn checkpoints.";
            return notice("No workspace folder", note, None, &p, &t);
        }
        Access::Off => {
            let note = "Change this workspace from No Access before opening Review or Files.";
            return notice("File access is off", note, None, &p, &t);
        }
        Access::Folder(_) => {}
    }
    if s.open_chat_id().is_none() {
        return notice("No active chat", "Open a chat to inspect per-turn Git checkpoints.", None, &p, &t);
    }
    let panel = &s.git.panel.turn;
    let loading = || skeleton("Loading turn checkpoints", &p);
    match &panel.list {
        None => {
            return match panel.list_error.as_deref().filter(|_| panel.list_read.is_none()) {
                Some(error) => failed("Could not load turn checkpoints", error, |s, _| read_list(s), &p, &t),
                None => loading(),
            };
        }
        Some(Recorded::NotGit) => {
            let note = "Per-turn checkpoints are recorded automatically for Git workspaces.";
            return notice("Not a Git repository", note, None, &p, &t);
        }
        Some(Recorded::Turns(turns)) if turns.is_empty() => {
            let note = "Settled coding turns in this Git workspace will record per-turn checkpoints here.";
            return notice("No turn checkpoints yet", note, None, &p, &t);
        }
        Some(Recorded::Turns(_)) => {}
    }
    // A turn newer than the list: it is being read.
    let Some(turn) = panel.turn() else { return loading() };
    let mut body = col()
        .key("environment-review-turn")
        .role("group")
        .label("Turn")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(header(s, turn, &p, &t))
        .child(line(&p));
    match &panel.step {
        RollbackStep::Blocked(reason) if !turn.rolled_back => {
            let copy = copy_button("git-review-turn-blocked-copy", panel, Variant::Filled, &p, &t);
            let strip = strip("git-review-turn-blocked", Tone::Warning, reason, &p, &t);
            body = body.child(strip.role("status").live_region(LiveRegion::Polite).child(copy)).child(line(&p));
        }
        RollbackStep::Failed(reason) if !turn.rolled_back => body = body.child(alert(reason, &p, &t)).child(line(&p)),
        _ => {}
    }
    if let Some(note) = &panel.note {
        body = body.child(alert(note, &p, &t)).child(line(&p));
    }
    let Some(diff) = &panel.diff else {
        return body.child(match &panel.diff_error {
            Some(error) => failed("Could not load turn diff", error, |s, _| read_diff(s), &p, &t),
            None => skeleton("Loading turn diff", &p),
        });
    };
    if diff.excluded_import_file_count > 0 {
        let count = diff.excluded_import_file_count;
        let files = if count == 1 { "file" } else { "files" };
        let words = format!("Excluded {count} unrelated {files} from a Git HEAD change during this turn.");
        let words = text(words).font(t.mini).color(p.text2).wrap();
        body = body.child(row().w_full().px(12.0).py(6.0).fill(p.well).child(words)).child(line(&p));
    }
    if diff.files.is_empty() {
        let note = "The working tree matched the pre-turn baseline checkpoint.";
        return body.child(notice("No file changes in this turn", note, None, &p, &t));
    }
    files::view(s, body, &p, &t)
}

/// `Turn 2 · 3 files (rolled back)`.
fn turn_label(at: usize, turn: &RecordedTurnCheckpoint) -> String {
    let files = if turn.file_count == 1 { "file" } else { "files" };
    let rolled_back = if turn.rolled_back { " (rolled back)" } else { "" };
    format!("Turn {} \u{b7} {} {files}{rolled_back}", at + 1, turn.file_count)
}

/// The picker, how much the turn changed, Copy reverse patch and Rollback turn.
fn header(s: &App, turn: &RecordedTurnCheckpoint, p: &Pal, t: &Type) -> El {
    let panel = &s.git.panel.turn;
    let at = panel.turns().iter().position(|other| other.turn_id == turn.turn_id).unwrap_or_default();
    let mut select = el().w(220.0).child(
        select_trigger(
            TURN_SELECT_KEY,
            "Select turn checkpoint",
            &turn_label(at, turn),
            panel.menu_open,
            (SelectSize::Small, false),
            |s: &mut App| {
                let panel = &mut s.git.panel.turn;
                (panel.menu_open, panel.menu_highlight) = (!panel.menu_open, None);
            },
            p,
            t,
        )
        .w_full(),
    );
    if panel.menu_open {
        select = select.child(turn_menu(s, p, t));
    }
    let mut chosen = row().items_center().gap(8.0).min_w(0.0).child(select);
    if let Some(diff) = &panel.diff {
        let (added, deleted) = (diff.summary.additions, diff.summary.deletions);
        let count = |words: String, tone: Tone| text(words).font(t.mini).color(p.status(tone).ink).nowrap();
        chosen = chosen.child(
            row()
                .role("group")
                .label(format!("{added} added and {deleted} removed lines"))
                .gap(4.0)
                .child(count(format!("+{added}"), Tone::Green).a11y_hidden())
                .child(count(format!("\u{2212}{deleted}"), Tone::Red).a11y_hidden()),
        );
    }
    let actions = row()
        .items_center()
        .gap(6.0)
        .child(copy_button(TURN_COPY_KEY, panel, Variant::Transparent, p, t))
        .child(rollback_action(s, turn, p, t));
    row().w_full().flex_wrap().items_center().justify_between().gap(8.0).px(12.0).py(8.0).child(chosen).child(actions)
}

/// The recorded turns, newest first.
fn turn_menu(s: &App, p: &Pal, t: &Type) -> El {
    let motion = kit(s).2;
    let panel = &s.git.panel.turn;
    let entries: Vec<MenuEntry> = panel
        .turns()
        .iter()
        .enumerate()
        .rev()
        .map(|(at, turn)| MenuEntry::Option {
            item: MenuItem::new(&turn.turn_id, &turn_label(at, turn)),
            checked: Some(&turn.turn_id) == panel.shown.as_ref(),
        })
        .collect();
    let handlers = MenuHandlers {
        select: std::rc::Rc::new(|s: &mut App, turn_id: &str, tx: &mut Tx| {
            s.git.panel.turn.menu_open = false;
            if s.git.panel.turn.shown.as_deref() != Some(turn_id) {
                show(s, Some(turn_id.to_owned()));
            }
            tx.focus(TURN_SELECT_KEY, false);
        }),
        highlight: std::rc::Rc::new(|s: &mut App, row| s.git.panel.turn.menu_highlight = row),
        dismiss: Box::new(|s: &mut App, _: &mut Tx| s.git.panel.turn.menu_open = false),
    };
    let key = format!("{TURN_SELECT_KEY}-menu");
    menu(&key, TURN_SELECT_KEY, &entries, panel.menu_highlight, handlers, &motion, p, t)
        .max_h(320.0)
        .scroll(rune::ScrollSpec::default())
}

fn copy_button(key: &str, panel: &TurnPanel, variant: Variant, p: &Pal, t: &Type) -> El {
    let (glyph, label) =
        if panel.copied_at.is_some() { (&lucide::CHECK, "Copied") } else { (&lucide::COPY, "Copy reverse patch") };
    Button::<App>::new(key, label)
        .variant(variant)
        .size(Size::Small)
        .icon(glyph)
        .disabled(panel.files().is_empty())
        .on_press(|s: &mut App, _| {
            if let Some(turn_id) = s.git.panel.turn.shown.clone() {
                s.copy_reverse_patch_of_open_chat(&turn_id, TurnPlace::Review);
            }
        })
        .build(p, t)
}

/// `Rollback turn`, its second step, or that it is done.
fn rollback_action(s: &App, turn: &RecordedTurnCheckpoint, p: &Pal, t: &Type) -> El {
    let panel = &s.git.panel.turn;
    if turn.rolled_back || panel.step == RollbackStep::Done {
        return row()
            .key("git-review-turn-rolled-back")
            .role("status")
            .live_region(LiveRegion::Polite)
            .items_center()
            .gap(4.0)
            .px(8.0)
            .py(4.0)
            .radius(RADII.control)
            .fill(p.well)
            .child(rune::icon(&lucide::CHECK, 12.0).color(p.text2).a11y_hidden())
            .child(text("Rolled back").font(t.mini).color(p.text2).nowrap());
    }
    let running = panel.step == RollbackStep::RollingBack;
    if running || panel.step == RollbackStep::Confirming {
        return row()
            .items_center()
            .gap(4.0)
            .child(
                Button::<App>::new(TURN_CONFIRM_KEY, if running { "Rolling back\u{2026}" } else { "Confirm rollback" })
                    .variant(Variant::Destructive)
                    .size(Size::Small)
                    .disabled(running)
                    .on_press(|s: &mut App, _| {
                        if let Some(turn_id) = s.git.panel.turn.shown.clone() {
                            s.rollback_turn_of_open_chat(&turn_id, TurnPlace::Review);
                        }
                    })
                    .build(p, t),
            )
            .child(
                Button::<App>::new(TURN_CANCEL_KEY, "Cancel")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(running)
                    .on_press(|s: &mut App, tx| {
                        set_step(s, RollbackStep::Idle);
                        tx.focus(TURN_ROLLBACK_KEY, true);
                    })
                    .build(p, t),
            );
    }
    // The reply's footer may be putting files of this chat back.
    let busy = panel.owner.as_ref().is_some_and(|(_, chat_id)| s.is_rolling_back(chat_id));
    Button::<App>::new(TURN_ROLLBACK_KEY, "Rollback turn")
        .size(Size::Small)
        .icon(&lucide::ROTATE_CCW)
        .disabled(busy || panel.files().is_empty())
        .on_press(|s: &mut App, tx| {
            set_step(s, RollbackStep::Confirming);
            // The button is gone: the way out takes its place under the keyboard.
            tx.focus(TURN_CANCEL_KEY, true);
        })
        .build(p, t)
}

fn strip(key: &'static str, tone: Tone, words: &str, p: &Pal, t: &Type) -> El {
    let status = p.status(tone);
    row()
        .key(key)
        .w_full()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .py(8.0)
        .fill(status.surface)
        .child(text(words.to_owned()).font(t.small).color(status.ink).wrap().min_w(0.0).grow(1.0))
}

fn alert(words: &str, p: &Pal, t: &Type) -> El {
    strip("git-review-turn-error", Tone::Red, words, p, t).role("alert").live_region(LiveRegion::Assertive)
}
