//! The sidebar model: organization, preferences and their store, local workspace groups, row
//! context, and the menu and selection models the Rune view renders.

mod menus;
pub mod organize;
pub mod prefs;
pub mod row_context;
pub mod store;
pub mod workspace_groups;

pub use menus::*;
pub use organize::*;
pub use prefs::*;
pub use row_context::*;
pub use store::*;
pub use workspace_groups::*;
