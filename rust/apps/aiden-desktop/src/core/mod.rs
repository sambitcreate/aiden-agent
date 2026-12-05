//! Pure cores ported 1:1 from the Electron main process (each module names its TS source).
//! `desktop_cli` and `window_options` are wired into the app; `native_ipc`,
//! `shortcut_registration`, `shortcut_transaction` and `transcript_images` are ported and
//! tested but not yet reached by the app (the parity ledger marks them partial).

pub mod desktop_cli;
pub mod native_ipc;
pub mod shortcut_registration;
pub mod shortcut_transaction;
pub mod transcript_images;
pub mod window_options;
