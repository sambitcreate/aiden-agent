//! Agent tools: `read_file`, `write_file`, `edit_file`, `list_dir`, `glob`, `grep`, `run_command`,
//! `web_fetch`, `web_search`; descriptors, summaries, the side-by-side policy and the bounded shell.

#![forbid(unsafe_code)]

pub mod bounded_shell;
pub mod coding;
pub mod foreground;
pub mod image_save;
pub mod mcp_tool_result;
pub mod model_file_policy;
pub mod running_groups;
pub mod seam;
pub mod share_image;
pub mod side_by_side;
pub mod subagent_coding;
pub mod tool_output_context;
pub mod tool_output_store;
pub mod web;
pub mod web_extract;
