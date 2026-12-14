#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::type_complexity,
    reason = "parity test helpers fail loudly on fixture errors"
)]

mod aiden_ui_compile;
mod aiden_ui_draft;
mod aiden_ui_evaluate;
mod aiden_ui_parse;
mod aiden_ui_validate;
mod aiden_ui_visual;
mod generative_ui;
mod generative_ui_bridge;
mod generative_ui_draft;
mod generative_ui_host_libraries;
mod generative_ui_html;
mod generative_ui_placements;
mod generative_ui_preview_store;
mod generative_ui_protocol;
mod generative_ui_theme;
mod vendor_generative_ui_libs;
mod visual_snapshot_core;
mod visual_snapshots;
