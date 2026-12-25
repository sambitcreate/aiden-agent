//! Cores ported 1:1 from the Electron main process (each module names its TS source), all wired
//! into the app.

pub mod background_tray;
pub mod desktop_cli;
pub mod external_editors;
pub mod native_ipc;
pub mod reveal_in_folder;
pub mod shortcut_registration;
pub mod shortcut_transaction;
pub mod transcript_images;
pub mod window_options;
