//! What the Images pages show, and what happens next. No I/O: see [`crate::host`].

pub mod actions;
pub mod canvas;
pub mod editor;
pub mod gallery;
pub mod home;
pub mod menu;
pub mod viewer;

use std::collections::BTreeMap;

use aiden_create_images::run_types::RunSnapshot;

use crate::core::session::Autosave;
use crate::core::viewer::ImageActionOp;
use crate::host::{Ctx, ImagesEffect, ImagesReply, ImagesRequest, ImagesRoute};

use editor::{Editor, EditorReply};
use home::{Home, HomeReply};
use menu::OpenMenu;
use viewer::Viewer;

/// Who a request's answer goes to. Page answers name the page that asked, so a page that has been
/// replaced never hears them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pending {
    Gallery,
    Home(u64, HomeReply),
    Editor(u64, EditorReply),
    /// A save, for the autosave of this number: the open editor's, or one that was left.
    Saved(u64),
    Original(String),
    Action(ImageActionOp),
}

/// What the state asks the app for, in order.
#[derive(Debug, Default)]
pub(crate) struct Outbox {
    next_id: u64,
    effects: Vec<ImagesEffect>,
    pending: BTreeMap<u64, Pending>,
}

impl Outbox {
    pub(crate) fn send(&mut self, pending: Pending, request: ImagesRequest) -> u64 {
        let id = self.next();
        self.pending.insert(id, pending);
        self.effects.push(ImagesEffect::Send { id, request });
        id
    }

    /// A number no request or page has had.
    pub(crate) fn next(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub(crate) fn effect(&mut self, effect: ImagesEffect) {
        self.effects.push(effect);
    }

    pub(crate) fn focus(&mut self, key: impl Into<String>, ring: bool) {
        self.effects.push(ImagesEffect::Focus { key: key.into(), ring });
    }
}

/// An editor that was left with a save still to finish.
#[derive(Debug)]
struct Leaving {
    save_id: u64,
    workflow_id: String,
    autosave: Autosave,
}

/// The message a request that could not be answered at all shows.
pub(crate) const SOMETHING_WENT_WRONG: &str = "Something went wrong.";

#[derive(Debug, Default)]
pub struct ImagesUi {
    pub home: Option<Home>,
    pub editor: Option<Editor>,
    pub viewer: Viewer,
    pub menu: Option<OpenMenu>,
    /// Whether the file manager is Finder.
    pub is_mac: bool,
    /// The text field with focus, which draws its fill deeper.
    pub focused_field: Option<String>,
    /// Takes typing meant for a field that has just gone.
    pub(crate) spare: rune::TextEdit,
    leaving: Vec<Leaving>,
    pub(crate) out: Outbox,
}

impl ImagesUi {
    pub fn new(is_mac: bool) -> Self {
        Self { is_mac, ..Self::default() }
    }

    /// Shows a route; `None` leaves the Images pages. Leaving an editor saves its last edit.
    pub fn open(&mut self, route: Option<&ImagesRoute>, cx: &mut Ctx<'_>) {
        let keep_home = matches!(route, Some(ImagesRoute::Home(_))) && self.home.is_some();
        let keep_editor = matches!((route, &self.editor), (Some(ImagesRoute::Workflow(id)), Some(editor)) if editor.workflow_id == *id);
        if let (Some(ImagesRoute::Home(view)), Some(home)) = (route, &self.home)
            && home.view == *view
        {
            return;
        }
        if keep_editor {
            return;
        }
        self.close_menu(false, cx);
        self.viewer.close(cx.layers);
        if !keep_home && let Some(mut home) = self.home.take() {
            home.close(cx.layers);
        }
        if let Some(editor) = self.editor.take() {
            self.leave_editor(editor, cx);
        }
        match route {
            Some(ImagesRoute::Home(view)) => match &mut self.home {
                Some(home) => home.show(*view),
                None => self.home = Some(Home::open(*view, &mut self.out)),
            },
            Some(ImagesRoute::Workflow(id)) => self.editor = Some(Editor::open(id.clone(), &mut self.out)),
            None => {}
        }
        self.settle(cx);
    }

    /// The route on screen.
    pub fn route(&self) -> Option<ImagesRoute> {
        match (&self.home, &self.editor) {
            (_, Some(editor)) => Some(ImagesRoute::Workflow(editor.workflow_id.clone())),
            (Some(home), None) => Some(ImagesRoute::Home(home.view)),
            (None, None) => None,
        }
    }

    /// Leaving flushes the last edit. The close guard is released only once it is saved: an edit
    /// that could not be saved keeps quit asking.
    fn leave_editor(&mut self, mut editor: Editor, cx: &mut Ctx<'_>) {
        editor.close_dialogs(cx.layers);
        let Some(mut autosave) = editor.autosave.take() else { return };
        autosave.flush();
        self.leaving.push(Leaving { save_id: editor.save_id, workflow_id: editor.workflow_id, autosave });
        self.poll_leaving(cx.now);
    }

    /// The window closes and the person gave the unsaved edits up: nothing saves them any more, and
    /// nothing asks about them again.
    pub fn discard_unsaved(&mut self) {
        if let Some(editor) = &mut self.editor {
            editor.discard(&mut self.out);
        }
        self.leaving.clear();
        self.out.effect(ImagesEffect::Guard { dirty: false, saving: false, title: None });
    }

    fn poll_leaving(&mut self, now: i64) {
        let Self { leaving, out, .. } = self;
        leaving.retain_mut(|left| {
            if let Some(request) = left.autosave.poll(now) {
                out.send(Pending::Saved(left.save_id), editor::save_request(&left.workflow_id, request));
            }
            let Some(outcome) = left.autosave.take_flush_outcome() else { return true };
            if outcome.ok {
                out.effect(ImagesEffect::Guard { dirty: false, saving: false, title: None });
            }
            false
        });
    }

    /// The answer to a request.
    pub fn deliver(&mut self, id: u64, answer: Result<ImagesReply, String>, cx: &mut Ctx<'_>) {
        let Some(pending) = self.out.pending.remove(&id) else { return };
        match pending {
            Pending::Gallery => {
                let answer = answer.and_then(|reply| match reply {
                    ImagesReply::Gallery(gallery) => Ok(gallery),
                    _ => Err(String::new()),
                });
                if let Some(home) = &mut self.home {
                    home.gallery.deliver(id, answer.clone());
                }
                if let Some(editor) = &mut self.editor {
                    editor.gallery.deliver(id, answer);
                }
            }
            Pending::Home(epoch, what) => {
                if let Some(home) = self.home.as_mut().filter(|home| home.epoch == epoch) {
                    home.deliver(what, answer, &mut self.out, cx);
                }
            }
            Pending::Editor(epoch, what) => {
                if self.editor.as_ref().is_some_and(|editor| editor.epoch == epoch) {
                    self.editor_answered(what, answer, cx);
                }
            }
            Pending::Saved(save_id) => {
                let open = self.editor.as_mut().filter(|editor| editor.save_id == save_id);
                let left = self.leaving.iter_mut().find(|left| left.save_id == save_id);
                let autosave = open.and_then(|editor| editor.autosave.as_mut()).or(left.map(|left| &mut left.autosave));
                if let Some(autosave) = autosave {
                    autosave.complete(editor::save_answer(answer));
                }
            }
            Pending::Original(asset_id) => {
                let url = match answer {
                    Ok(ImagesReply::Action(response)) => viewer::original_url(response),
                    _ => None,
                };
                self.viewer.original(asset_id, url);
            }
            Pending::Action(op) => {
                let answer = answer.and_then(|reply| match reply {
                    ImagesReply::Action(response) => Ok(response),
                    _ => Err(String::new()),
                });
                self.action_answered(op, answer);
            }
        }
        self.settle(cx);
    }

    /// `imageWorkflows:run-changed`.
    pub fn run_changed(&mut self, snapshot: &RunSnapshot, cx: &mut Ctx<'_>) {
        if let Some(home) = &mut self.home {
            home.gallery.run_changed(snapshot, &mut self.out);
        }
        if let Some(editor) = &mut self.editor {
            editor.gallery.run_changed(snapshot, &mut self.out);
        }
        self.run_snapshot(snapshot);
        self.settle(cx);
    }

    /// When the clock alone next has something to do (an autosave).
    pub fn next_due(&self) -> Option<i64> {
        let editor = self.editor.as_ref().and_then(|editor| editor.autosave.as_ref());
        editor.and_then(Autosave::due_at)
    }

    /// Brings everything that follows from the state up to date. Runs after every change, and when
    /// [`Self::next_due`] comes.
    pub fn settle(&mut self, cx: &mut Ctx<'_>) {
        self.settle_editor(cx);
        self.poll_leaving(cx.now);
        self.settle_viewer(cx);
    }

    pub fn take_effects(&mut self) -> Vec<ImagesEffect> {
        std::mem::take(&mut self.out.effects)
    }
}
