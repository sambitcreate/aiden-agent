//! Environment → Files (`files-panel.tsx`): the tree and its index, the editor, and what each
//! workspace folder leaves behind when another one comes on screen.

pub mod comments;
mod editor;
pub mod index;
pub mod markdown_preview;
pub mod open;
pub mod preview;
pub(crate) mod save;
pub mod session;
pub mod tree;

pub(crate) use editor::FILE_SCROLL_KEY;
