//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

mod support;

mod chat_list_selection;
mod chat_row;
mod chat_row_context;
mod chat_row_status;
mod chat_shell_interactions;
mod chat_sidebar;
mod chat_sidebar_scope;
mod chat_top_bar_presence;
mod chat_top_bar_subagents;
mod command_system;
mod focus_recovery;
mod focus_regions;
mod inbox_view;
mod roving_rows;
mod sidebar_organize_menu;
mod sidebar_overflow_menu;
mod sidebar_primary_nav;
mod use_resize_handle;
mod window_controls;
