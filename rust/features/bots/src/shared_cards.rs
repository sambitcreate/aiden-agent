//! Shared Bot card chrome. The cards themselves are `aiden_ui::components::bot_cards`, because the
//! Bot chat (`aiden-feature-bots-pages`) draws the same ones.

pub use aiden_ui::components::bot_cards::*;
pub use aiden_ui::components::notice_card::{NoticeCard, NoticeTone, notice_card};
