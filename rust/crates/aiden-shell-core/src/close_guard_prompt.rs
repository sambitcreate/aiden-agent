//! `main/services/close-guard-prompt.ts`: the words of the prompt shown when a close or reload would
//! lose work: which surfaces are still saving, or hold unsaved work.

/// A surface that can hold unsaved work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseGuardSurface {
    Editor,
    Images,
    Design,
}

/// Which surfaces hold the unsaved or saving work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloseGuardSources {
    pub dirty: Vec<CloseGuardSurface>,
    pub saving: Vec<CloseGuardSurface>,
    /// The image workflow's title, while it is unsaved or saving.
    pub images_label: Option<String>,
}

/// A file with unsaved edits in the Files editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsavedFile {
    pub path: String,
    /// Its workspace, when that is not the one on screen.
    pub workspace: Option<String>,
}

impl UnsavedFile {
    fn name(&self) -> String {
        match &self.workspace {
            Some(workspace) => format!("“{}” in “{workspace}”", self.path),
            None => format!("“{}”", self.path),
        }
    }
}

/// What the person asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseGuardAction {
    Close,
    Reload,
}

/// One prompt; with two buttons, the second discards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseGuardPrompt {
    pub title: &'static str,
    pub message: String,
    pub detail: Option<String>,
    pub buttons: Vec<&'static str>,
}

fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The surfaces named in a list, the Files editor first. Work from no named surface is the
/// editor's.
fn surfaces(list: &[CloseGuardSurface]) -> Vec<CloseGuardSurface> {
    use CloseGuardSurface::{Design, Editor, Images};
    let named: Vec<_> = [Editor, Images, Design].into_iter().filter(|surface| list.contains(surface)).collect();
    if named.is_empty() { vec![Editor] } else { named }
}

fn name_of(surface: CloseGuardSurface, images_label: Option<&str>) -> String {
    match surface {
        CloseGuardSurface::Editor => "the open file".to_owned(),
        CloseGuardSurface::Images => images_label
            .map_or_else(|| "the image workflow".to_owned(), |label| format!("the image workflow “{label}”")),
        CloseGuardSurface::Design => "the design canvas".to_owned(),
    }
}

/// The "wait, still saving" notice, shown with a single Keep Aiden Open button.
pub fn close_guard_saving_prompt(sources: &CloseGuardSources, action: CloseGuardAction) -> CloseGuardPrompt {
    let saving = surfaces(&sources.saving);
    let title = match saving.as_slice() {
        [CloseGuardSurface::Images] => "Image workflow save in progress",
        [CloseGuardSurface::Design] => "Design canvas save in progress",
        _ => "File save in progress",
    };
    let names: Vec<_> = saving.iter().map(|surface| name_of(*surface, sources.images_label.as_deref())).collect();
    let before = match action {
        CloseGuardAction::Close => "closing Aiden",
        CloseGuardAction::Reload => "reloading",
    };
    CloseGuardPrompt {
        title,
        message: format!("Wait for {} to finish saving before {before}.", join_names(&names)),
        detail: None,
        buttons: vec!["Keep Aiden Open"],
    }
}

/// The "discard unsaved work?" question; `files` are the editor's unsaved files. Main keeps one
/// open file and names it; here every workspace may hold one, and each is named.
pub fn close_guard_discard_prompt(
    sources: &CloseGuardSources,
    files: &[UnsavedFile],
    action: CloseGuardAction,
) -> CloseGuardPrompt {
    let dirty = surfaces(&sources.dirty);
    // The Files editor speaks of edits; the canvas and workflows, of changes.
    let edits = dirty.contains(&CloseGuardSurface::Editor);
    let noun = if edits { "edits" } else { "changes" };
    let names: Vec<_> = dirty
        .iter()
        .flat_map(|surface| match surface {
            CloseGuardSurface::Editor if !files.is_empty() => files.iter().map(UnsavedFile::name).collect(),
            surface => vec![name_of(*surface, sources.images_label.as_deref())],
        })
        .collect();
    let joined = join_names(&names);
    let mut letters = joined.chars();
    let subject = letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect());
    let verb = if names.len() == 1 { "has" } else { "have" };
    let (closing, discard) = match (action, edits) {
        (CloseGuardAction::Close, true) => ("Closing", "Discard Edits and Close"),
        (CloseGuardAction::Close, false) => ("Closing", "Discard Changes and Close"),
        (CloseGuardAction::Reload, true) => ("Reloading", "Discard Edits and Reload"),
        (CloseGuardAction::Reload, false) => ("Reloading", "Discard Changes and Reload"),
    };
    CloseGuardPrompt {
        title: if edits { "Discard unsaved edits?" } else { "Discard unsaved changes?" },
        message: format!("{subject} {verb} {noun} that have not been saved."),
        detail: Some(format!("{closing} Aiden will permanently discard those {noun}.")),
        buttons: vec!["Keep Editing", discard],
    }
}
