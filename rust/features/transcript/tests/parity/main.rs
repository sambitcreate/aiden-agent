//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, reason = "tests fail loudly on missing elements")]

mod activity_feed;
mod aiden_ui_block;
mod ask_user_question_recap;
mod chat_find_bar;
mod fork_summary_card;
mod interface_polish;
mod link_opener;
mod markdown_math;
mod message_attachments_snapshots;
mod message_bubble;
mod message_list_settle;
mod message_list_visuals;
mod provider_failure_callout;
mod reasoning_block;
mod scroll_area_follow;
mod sticky_section;
mod streaming_markdown_reveal;
mod streaming_motion_contract;
mod support;
mod transcript_image;
