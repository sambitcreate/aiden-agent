//! Inline page text edits on static HTML frames (`renderer/design/page-text-edits.ts`):
//! serialized write queue, plain-text file edits with ⌘Z/redo stacks, and formatting/unplaced
//! fallback comments queued for Aiden.

use std::collections::VecDeque;

use aiden_design_core::bridge_messages::{DesignBridgeCommand, DesignBridgeMessage, DesignTextCommand};
use aiden_design_core::comments::DesignPageElement;
use aiden_design_core::schema::DesignCanvas;
use aiden_design_core::text_edit::{DesignTextChange, reverse_design_text_changes};

use crate::app_actions::support::{AppToastStackExt, NamedToastStack};

/// Currently active inline text editing target (`PageTextEditing`).
#[derive(Clone, Debug, PartialEq)]
pub struct PageTextEditing {
    pub frame_id: String,
    pub element: DesignPageElement,
}

/// Why an edit was handed off to Aiden as a queued comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageEditHandOffReason {
    Format,
    Unplaced,
    Changed,
    Unsaved,
}

impl PageEditHandOffReason {
    /// Toast note shown when handing off to Aiden (`HAND_OFF_NOTES`).
    pub const fn toast_message(self) -> &'static str {
        match self {
            Self::Format => "Aiden will make this formatting change with your next message.",
            Self::Unplaced => {
                "These words appear more than once in the file, so Aiden will make the change with your next message."
            }
            Self::Changed => "The file changed while saving, so Aiden will make this change with your next message.",
            Self::Unsaved => "The canvas couldn't be saved yet, so Aiden will make this change with your next message.",
        }
    }
}

/// Reply from `designCanvas:editText`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditDesignTextReason {
    Ambiguous,
    NotFound,
    TooLong,
    Changed,
    Unchanged,
    Other,
}

/// Outcome of `designCanvas:editText` (`Err(())` models an IPC throw / unreachable main).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditDesignTextReply {
    Ok,
    Refused(EditDesignTextReason),
    TransportError,
}

fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Builds the note Aiden receives for an edit it has to make (`pageEditNote`).
pub fn page_edit_note(plain: bool, changes: &[DesignTextChange], before_html: &str, after_html: &str) -> String {
    if plain && !changes.is_empty() {
        let lines: Vec<String> =
            changes.iter().map(|c| format!("\"{}\" to \"{}\"", squash(&c.before), squash(&c.after))).collect();
        return format!("Change the text {} in this element. Keep everything else as it is.", lines.join(", and "));
    }
    format!(
        "Change this element to match my edit, keeping the rest of the page as it is.\nIt was: {before_html}\nMake it: {after_html}"
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileEdit {
    frame_id: String,
    changes: Vec<DesignTextChange>,
    stamp: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepDirection {
    Undo,
    Redo,
}

#[derive(Clone, Debug)]
struct WriteTask {
    frame_id: String,
    edit: FileEdit,
    plain: bool,
    changes: Vec<DesignTextChange>,
    before_html: String,
    after_html: String,
    element: Option<DesignPageElement>,
}

#[derive(Clone, Debug)]
enum QueuedTask {
    Write(Box<WriteTask>),
    Step { direction: StepDirection, pressed_for: FileEdit, generation: u64 },
}

/// The task whose turn it is.
#[derive(Clone, Debug)]
enum ActiveTask {
    Write(Box<WriteTask>),
    Step { direction: StepDirection, edit: FileEdit, generation: u64 },
}

/// A file write asked of main (`designCanvas:editText`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageTextWrite {
    pub frame_id: String,
    pub changes: Vec<DesignTextChange>,
    pub stamp: Option<String>,
}

/// Queues a comment for Aiden on a frame's element; `false` when the canvas is full.
pub type QueueComment<'a> = &'a mut dyn FnMut(&str, &DesignPageElement, &str) -> bool;

/// Side effect emitted when processing [`PageTextEditsController`] operations.
#[derive(Clone, Debug, PartialEq)]
pub enum PageTextEditEffect {
    /// Post a bridge command to `frame_id`'s page window.
    PostCommand { frame_id: String, command: DesignBridgeCommand },
    /// Reload every frame of `path` except `keep`.
    Reload { path: String, keep: Option<String> },
    /// Queued comment handed off to Aiden.
    QueuedComment { frame_id: String, element: DesignPageElement, note: String },
}

/// Host callbacks used while draining [`PageTextEditsController`]'s serialized write queue.
pub trait PageTextEditsHost {
    /// Flushes the canvas document before writing the page file (`flush()`).
    fn flush(&mut self) -> bool;
    /// Writes `changes` to the page file (`designCanvas:editText`).
    fn edit_text(
        &mut self,
        chat_id: &str,
        frame_id: &str,
        changes: &[DesignTextChange],
        stamp: Option<&str>,
    ) -> EditDesignTextReply;
    /// Queues a fallback comment on `frame_id`; returns `false` if the canvas comment cap is full.
    fn queue_comment(&mut self, frame_id: &str, element: &DesignPageElement, note: &str) -> bool;
}

/// State machine porting `usePageTextEdits` (`renderer/design/page-text-edits.ts`).
#[derive(Clone, Debug)]
pub struct PageTextEditsController {
    chat_id: String,
    editing: Option<PageTextEditing>,
    undo_stack: Vec<FileEdit>,
    redo_stack: Vec<FileEdit>,
    queued_undo: usize,
    queued_redo: usize,
    history_generation: u64,
    queue: VecDeque<QueuedTask>,
    active: Option<ActiveTask>,
}

impl PageTextEditsController {
    /// Creates a controller for `chat_id`.
    pub fn new(chat_id: impl Into<String>) -> Self {
        Self {
            chat_id: chat_id.into(),
            editing: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            queued_undo: 0,
            queued_redo: 0,
            history_generation: 0,
            queue: VecDeque::new(),
            active: None,
        }
    }

    /// The chat whose pages this edits.
    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    /// Currently active inline text editing session, if any.
    pub fn editing(&self) -> Option<&PageTextEditing> {
        self.editing.as_ref()
    }

    /// Number of tasks still queued in the serialized write queue.
    pub fn pending_tasks(&self) -> usize {
        self.queue.len()
    }

    fn file_name(doc: &DesignCanvas, frame_id: &str) -> String {
        if let Some(frame) = doc.frames.iter().find(|entry| entry.id == frame_id) {
            if let Some(path) = frame.path.as_deref()
                && let Some(base) = path.rsplit('/').next()
                && !base.is_empty()
            {
                return base.to_owned();
            }
            if !frame.title.is_empty() {
                return frame.title.clone();
            }
        }
        "the page".to_owned()
    }

    fn reload_effect(doc: &DesignCanvas, frame_id: &str, shown_in_place: bool) -> Option<PageTextEditEffect> {
        let path = doc.frames.iter().find(|entry| entry.id == frame_id)?.path.clone()?;
        Some(PageTextEditEffect::Reload { path, keep: shown_in_place.then(|| frame_id.to_owned()) })
    }

    #[allow(clippy::too_many_arguments, reason = "internal helper mirrors TS handToAiden arguments")]
    fn hand_to_aiden(
        frame_id: &str,
        plain: bool,
        changes: &[DesignTextChange],
        before_html: &str,
        after_html: &str,
        element: Option<&DesignPageElement>,
        why: PageEditHandOffReason,
        queue_comment: QueueComment<'_>,
        toasts: &mut NamedToastStack,
        now_ms: f64,
        effects: &mut Vec<PageTextEditEffect>,
    ) {
        let Some(el) = element else {
            toasts.error("This edit couldn't be placed. Comment on the element instead.", now_ms);
            return;
        };
        let note = page_edit_note(plain, changes, before_html, after_html);
        if !queue_comment(frame_id, el, &note) {
            toasts.error("This canvas has too many comments. Delete some to send this edit.", now_ms);
            return;
        }
        effects.push(PageTextEditEffect::QueuedComment { frame_id: frame_id.to_owned(), element: el.clone(), note });
        toasts.push(why.toast_message(), now_ms);
    }

    /// Handles an `edit-start` or `edit-end` bridge message (`onMessage`).
    pub fn on_message(
        &mut self,
        frame_id: &str,
        message: DesignBridgeMessage,
        host: &mut dyn PageTextEditsHost,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> Vec<PageTextEditEffect> {
        self.receive(frame_id, message, &mut |id, element, note| host.queue_comment(id, element, note), toasts, now_ms)
    }

    /// Handles an `edit-start` or `edit-end` bridge message (`onMessage`) with the canvas's comments.
    pub fn receive(
        &mut self,
        frame_id: &str,
        message: DesignBridgeMessage,
        queue_comment: QueueComment<'_>,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> Vec<PageTextEditEffect> {
        let mut effects = Vec::new();
        match message {
            DesignBridgeMessage::EditStart { element } => {
                self.editing = Some(PageTextEditing { frame_id: frame_id.to_owned(), element });
            }
            DesignBridgeMessage::EditEnd { cancelled, plain, changes, before_html, after_html, element } => {
                if self.editing.as_ref().is_some_and(|cur| cur.frame_id == frame_id) {
                    self.editing = None;
                }
                if cancelled {
                    return effects;
                }
                if !plain {
                    Self::hand_to_aiden(
                        frame_id,
                        false,
                        &changes,
                        &before_html,
                        &after_html,
                        element.as_ref(),
                        PageEditHandOffReason::Format,
                        queue_comment,
                        toasts,
                        now_ms,
                        &mut effects,
                    );
                    return effects;
                }
                if changes.is_empty() {
                    return effects;
                }
                let edit = FileEdit {
                    frame_id: frame_id.to_owned(),
                    changes: changes.clone(),
                    stamp: element.as_ref().and_then(|el| el.source_path.clone()),
                };
                self.queue.push_back(QueuedTask::Write(Box::new(WriteTask {
                    frame_id: frame_id.to_owned(),
                    edit,
                    plain,
                    changes,
                    before_html,
                    after_html,
                    element,
                })));
            }
            _ => {}
        }
        effects
    }

    /// Sends a formatting command to the currently edited page frame (`command`).
    pub fn command(&self, name: DesignTextCommand, value: Option<String>) -> Option<PageTextEditEffect> {
        let editing = self.editing.as_ref()?;
        Some(PageTextEditEffect::PostCommand {
            frame_id: editing.frame_id.clone(),
            command: DesignBridgeCommand::EditCommand { command: name, value },
        })
    }

    /// Finishes or cancels the currently active edit (`finish`).
    pub fn finish(&self, cancel: bool) -> Option<PageTextEditEffect> {
        let editing = self.editing.as_ref()?;
        Some(PageTextEditEffect::PostCommand {
            frame_id: editing.frame_id.clone(),
            command: DesignBridgeCommand::EditFinish { cancel },
        })
    }

    fn queue_step(&mut self, direction: StepDirection) -> bool {
        let (stack, queued) = match direction {
            StepDirection::Undo => (&self.undo_stack, &mut self.queued_undo),
            StepDirection::Redo => (&self.redo_stack, &mut self.queued_redo),
        };
        let Some(index) = stack.len().checked_sub(1 + *queued) else {
            return false;
        };
        let Some(pressed_for) = stack.get(index).cloned() else {
            return false;
        };
        *queued += 1;
        let generation = self.history_generation;
        self.queue.push_back(QueuedTask::Step { direction, pressed_for, generation });
        true
    }

    /// Queues an undo step; returns `false` when no unqueued file edits remain (`undo`).
    pub fn undo(&mut self) -> bool {
        self.queue_step(StepDirection::Undo)
    }

    /// Queues a redo step; returns `false` when no unqueued undone file edits remain (`redo`).
    pub fn redo(&mut self) -> bool {
        self.queue_step(StepDirection::Redo)
    }

    /// Forgets the file-edit history when a canvas change takes over ⌘Z (`forget`). Any step
    /// already queued before `forget` still writes the edit it was pressed for.
    pub fn forget(&mut self) {
        if !self.undo_stack.is_empty() || !self.redo_stack.is_empty() {
            self.undo_stack.clear();
            self.redo_stack.clear();
            self.history_generation += 1;
        }
    }

    /// Takes the next queued task once the one before it has settled. `true` asks the caller to
    /// save the canvas and answer with [`Self::canvas_saved`].
    pub fn start_next(&mut self) -> bool {
        if self.active.is_some() {
            return false;
        }
        while let Some(task) = self.queue.pop_front() {
            match task {
                QueuedTask::Write(task) => {
                    self.active = Some(ActiveTask::Write(task));
                    return true;
                }
                QueuedTask::Step { direction, pressed_for, generation } => {
                    let edit = if self.history_generation == generation {
                        self.stack(direction).last().cloned()
                    } else {
                        Some(pressed_for)
                    };
                    if let Some(edit) = edit {
                        self.active = Some(ActiveTask::Step { direction, edit, generation });
                        return true;
                    }
                    self.step_finished(direction);
                }
            }
        }
        false
    }

    fn stack(&mut self, direction: StepDirection) -> &mut Vec<FileEdit> {
        match direction {
            StepDirection::Undo => &mut self.undo_stack,
            StepDirection::Redo => &mut self.redo_stack,
        }
    }

    fn step_finished(&mut self, direction: StepDirection) {
        let queued = match direction {
            StepDirection::Undo => &mut self.queued_undo,
            StepDirection::Redo => &mut self.queued_redo,
        };
        *queued = queued.saturating_sub(1);
    }

    /// The canvas was saved or couldn't be: returns the write to ask of main, answered with
    /// [`Self::written`]. Without one the task is over.
    pub fn canvas_saved(
        &mut self,
        saved: bool,
        queue_comment: QueueComment<'_>,
        toasts: &mut NamedToastStack,
        now_ms: f64,
        effects: &mut Vec<PageTextEditEffect>,
    ) -> Option<PageTextWrite> {
        let active = self.active.take()?;
        if saved {
            let edit = match &active {
                ActiveTask::Write(task) => task.edit.clone(),
                ActiveTask::Step { direction, edit, .. } => FileEdit {
                    changes: match direction {
                        StepDirection::Undo => reverse_design_text_changes(&edit.changes),
                        StepDirection::Redo => edit.changes.clone(),
                    },
                    ..edit.clone()
                },
            };
            self.active = Some(active);
            return Some(PageTextWrite { frame_id: edit.frame_id, changes: edit.changes, stamp: edit.stamp });
        }
        match active {
            ActiveTask::Write(task) => {
                Self::hand_task(&task, PageEditHandOffReason::Unsaved, queue_comment, toasts, now_ms, effects);
            }
            ActiveTask::Step { direction, .. } => {
                toasts
                    .error("The canvas couldn't be saved, so the file wasn't changed. Try again in a moment.", now_ms);
                self.step_finished(direction);
            }
        }
        None
    }

    fn hand_task(
        task: &WriteTask,
        why: PageEditHandOffReason,
        queue_comment: QueueComment<'_>,
        toasts: &mut NamedToastStack,
        now_ms: f64,
        effects: &mut Vec<PageTextEditEffect>,
    ) {
        Self::hand_to_aiden(
            &task.frame_id,
            task.plain,
            &task.changes,
            &task.before_html,
            &task.after_html,
            task.element.as_ref(),
            why,
            queue_comment,
            toasts,
            now_ms,
            effects,
        );
    }

    /// Main answered the write [`Self::canvas_saved`] asked for.
    pub fn written(
        &mut self,
        reply: EditDesignTextReply,
        doc: &DesignCanvas,
        queue_comment: QueueComment<'_>,
        toasts: &mut NamedToastStack,
        now_ms: f64,
        effects: &mut Vec<PageTextEditEffect>,
    ) {
        const FAILED: &str = "The page's file couldn't be changed.";
        match self.active.take() {
            None => {}
            Some(ActiveTask::Write(task)) => match reply {
                EditDesignTextReply::Ok => {
                    self.undo_stack.push(task.edit.clone());
                    let over = self.undo_stack.len().saturating_sub(50);
                    self.undo_stack.drain(0..over);
                    self.redo_stack.clear();
                    effects.extend(Self::reload_effect(doc, &task.frame_id, true));
                    toasts.success(format!("Saved the words to {}.", Self::file_name(doc, &task.frame_id)), now_ms);
                }
                EditDesignTextReply::Refused(
                    EditDesignTextReason::Ambiguous | EditDesignTextReason::NotFound | EditDesignTextReason::TooLong,
                ) => Self::hand_task(&task, PageEditHandOffReason::Unplaced, queue_comment, toasts, now_ms, effects),
                EditDesignTextReply::Refused(EditDesignTextReason::Changed) => {
                    Self::hand_task(&task, PageEditHandOffReason::Changed, queue_comment, toasts, now_ms, effects);
                }
                EditDesignTextReply::Refused(EditDesignTextReason::Unchanged) => {}
                EditDesignTextReply::Refused(EditDesignTextReason::Other) | EditDesignTextReply::TransportError => {
                    toasts.error(FAILED, now_ms);
                }
            },
            Some(ActiveTask::Step { direction, edit, generation }) => {
                self.step_written(direction, &edit, generation, reply, doc, toasts, now_ms, effects);
                self.step_finished(direction);
            }
        }
    }

    #[allow(clippy::too_many_arguments, reason = "the settled half of TS's step")]
    fn step_written(
        &mut self,
        direction: StepDirection,
        edit: &FileEdit,
        generation: u64,
        reply: EditDesignTextReply,
        doc: &DesignCanvas,
        toasts: &mut NamedToastStack,
        now_ms: f64,
        effects: &mut Vec<PageTextEditEffect>,
    ) {
        if reply == EditDesignTextReply::TransportError {
            toasts.error("The page's file couldn't be changed.", now_ms);
            return;
        }
        let ok = reply == EditDesignTextReply::Ok;
        if self.history_generation == generation && self.stack(direction).last() == Some(edit) {
            self.stack(direction).pop();
            if ok {
                let other = match direction {
                    StepDirection::Undo => StepDirection::Redo,
                    StepDirection::Redo => StepDirection::Undo,
                };
                self.stack(other).push(edit.clone());
            }
        }
        if !ok {
            toasts.error("The file changed since, so those words can't be put back.", now_ms);
            return;
        }
        effects.extend(Self::reload_effect(doc, &edit.frame_id, false));
        let name = Self::file_name(doc, &edit.frame_id);
        let said = match direction {
            StepDirection::Undo => format!("Put back the words in {name}."),
            StepDirection::Redo => format!("Saved the words to {name} again."),
        };
        toasts.push(said, now_ms);
    }

    /// Drains all queued writes and undo/redo steps strictly in FIFO order.
    pub fn drain_queue(
        &mut self,
        doc: &DesignCanvas,
        host: &mut dyn PageTextEditsHost,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> Vec<PageTextEditEffect> {
        let mut effects = Vec::new();
        while self.start_next() {
            let saved = host.flush();
            let write = self.canvas_saved(
                saved,
                &mut |id, element, note| host.queue_comment(id, element, note),
                toasts,
                now_ms,
                &mut effects,
            );
            if let Some(write) = write {
                let reply = host.edit_text(&self.chat_id, &write.frame_id, &write.changes, write.stamp.as_deref());
                self.written(
                    reply,
                    doc,
                    &mut |id, element, note| host.queue_comment(id, element, note),
                    toasts,
                    now_ms,
                    &mut effects,
                );
            }
        }
        effects
    }
}
