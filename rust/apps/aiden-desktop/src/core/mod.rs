//! Pure cores ported 1:1 from the Electron main process (each module names its TS source).
//! All seven cores here are wired into the app.

pub mod desktop_cli;
pub mod external_editors;
pub mod native_ipc;
pub mod shortcut_registration;
pub mod shortcut_transaction;
pub mod transcript_images;
pub mod window_options;
