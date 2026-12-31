//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, reason = "tests fail loudly on missing elements")]

mod activity_feed;
mod activity_feed_command_output;
mod activity_feed_files;
mod aiden_ui_block;
mod artifacts_panel;
mod ask_user_question_recap;
mod assistant_image_actions;
mod chat_find_bar;
mod chat_find_streaming;
mod composer_quotes;
mod follow_through_chips;
mod fork_summary_card;
mod generative_ui_html_chrome;
mod grabbed_element_chip;
mod html_artifact_frame;
mod image_generation_placeholder;
mod interface_polish;
mod link_open_dialog;
mod link_opener;
mod markdown_math;
mod mcp_app_frame;
mod mcp_app_host;
mod message_attachments_snapshots;
mod message_bubble;
mod message_list_settle;
mod message_list_visuals;
mod provider_failure_callout;
mod quote_cards;
mod reasoning_block;
mod scroll_area_follow;
mod selection_quote;
mod sticky_section;
mod streaming_markdown_reveal;
mod streaming_motion_contract;
mod subagent_chips;
mod subagent_status_groups;
mod support;
mod transcript_image;
mod turn_footer;
mod web_extract_recap;
