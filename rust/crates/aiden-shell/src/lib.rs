//! Shell views: `SplitView`, leading cluster, window controls, sidebar views and rows, dialogs, Add workspace menu, roving rows, focus regions, resize divider and the chat top bar; `SidebarHost`, `ChatTopBarHost`.
//!
//! Tier 3 Rune foundation crate (docs/plans/rust-rune-port-plan.md, section 2.2). Feature content
//! reaches the shell as `El` slots and closures; no feature crate is a dependency.
#![forbid(unsafe_code)]

pub mod chat_row;
pub mod commands;
pub mod dialogs;
pub mod fake;
pub mod focus_recovery;
pub mod focus_regions;
pub mod held_modifier_reveal;
pub mod host;
pub mod hover_preview;
pub mod inbox_view;
pub mod look;
pub mod menus;
pub mod organize_menu;
pub mod overflow;
pub mod parts;
pub mod primary_nav;
pub mod recovery;
pub mod region_stamp;
pub mod resize;
pub mod roving;
pub mod row_menus;
pub mod selection;
pub mod sidebar;
pub mod split;
pub mod status;
pub mod top_bar;
pub mod top_bar_presence;
pub mod window_controls;
pub mod workbench;
