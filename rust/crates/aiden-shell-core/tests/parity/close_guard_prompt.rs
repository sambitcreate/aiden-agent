//! port-of: main/services/close-guard-prompt.test.ts

use aiden_shell_core::close_guard_prompt::{
    CloseGuardAction::{Close, Reload},
    CloseGuardSources,
    CloseGuardSurface::{self, Design, Editor, Images},
    close_guard_discard_prompt, close_guard_saving_prompt,
};

fn dirty(surfaces: &[CloseGuardSurface], label: Option<&str>) -> CloseGuardSources {
    CloseGuardSources { dirty: surfaces.to_vec(), saving: Vec::new(), images_label: label.map(str::to_owned) }
}

fn saving(surfaces: &[CloseGuardSurface], label: Option<&str>) -> CloseGuardSources {
    CloseGuardSources { dirty: Vec::new(), saving: surfaces.to_vec(), images_label: label.map(str::to_owned) }
}

/// ts: unsaved design canvas work is named as the canvas, not as the open file
#[test]
fn unsaved_design_canvas_work_is_named_as_the_canvas_not_as_the_open_file() {
    let prompt = close_guard_discard_prompt(&dirty(&[Design], None), None, Close);
    assert_eq!(prompt.title, "Discard unsaved changes?");
    assert_eq!(prompt.message, "The design canvas has changes that have not been saved.");
    assert_eq!(prompt.detail.as_deref(), Some("Closing Aiden will permanently discard those changes."));
    assert_eq!(prompt.buttons, ["Keep Editing", "Discard Changes and Close"]);

    let saving = close_guard_saving_prompt(&saving(&[Design], None), Reload);
    assert_eq!(saving.title, "Design canvas save in progress");
    assert_eq!(saving.message, "Wait for the design canvas to finish saving before reloading.");
}

/// ts: every surface holding unsaved work is named, the open file first
#[test]
fn every_surface_holding_unsaved_work_is_named_the_open_file_first() {
    let prompt =
        close_guard_discard_prompt(&dirty(&[Design, Images, Editor], Some("Moodboard")), Some("src/app.ts"), Reload);
    assert_eq!(
        prompt.message,
        "“src/app.ts”, the image workflow “Moodboard” and the design canvas have edits that have not been saved."
    );
    assert_eq!(prompt.title, "Discard unsaved edits?");
    assert_eq!(prompt.buttons, ["Keep Editing", "Discard Edits and Reload"]);
    assert_eq!(
        close_guard_discard_prompt(&dirty(&[Images, Design], None), None, Close).message,
        "The image workflow and the design canvas have changes that have not been saved."
    );
}

/// ts: work from no named surface is the Files editor's, as its IPC path reports none
#[test]
fn work_from_no_named_surface_is_the_files_editors_as_its_ipc_path_reports_none() {
    let none = CloseGuardSources::default();
    assert_eq!(
        close_guard_discard_prompt(&none, Some("notes.md"), Close).message,
        "“notes.md” has edits that have not been saved."
    );
    assert_eq!(
        close_guard_discard_prompt(&none, None, Close).message,
        "The open file has edits that have not been saved."
    );
    let prompt = close_guard_saving_prompt(&none, Close);
    assert_eq!(prompt.title, "File save in progress");
    assert_eq!(prompt.message, "Wait for the open file to finish saving before closing Aiden.");
    assert_eq!(
        close_guard_saving_prompt(&saving(&[Images], Some("Shots")), Close).message,
        "Wait for the image workflow “Shots” to finish saving before closing Aiden."
    );
}
