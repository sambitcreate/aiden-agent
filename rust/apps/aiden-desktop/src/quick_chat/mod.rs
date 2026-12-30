//! Floating Quick Chat surface, state machine, and desktop wiring.

mod conversation;
pub mod desktop_wiring;
mod handoff;
mod model_choice;
mod question;
pub mod state;
pub mod view;
pub mod window;

pub use desktop_wiring::{handle_blur, hide, refresh_quick_chat, show, sync_live_turn, toggle};
pub use state::{FloatingChatState, QuickChatHost};
pub use view::floating_chat_view;
pub use window::{QUICK_CHAT_WINDOW_KEY, QuickChatBridge, QuickChatWindow, sync_main_bridge};
