//! Agent tools: `read_file`, `write_file`, `edit_file`, `list_dir`, `glob`, `grep`, `run_command`,
//! `web_fetch`, `web_search`; descriptors, summaries, the side-by-side policy and the bounded shell.

#![forbid(unsafe_code)]

pub mod bounded_shell;
pub mod coding;
pub mod image_save;
pub mod seam;
pub mod side_by_side;
pub mod web;
