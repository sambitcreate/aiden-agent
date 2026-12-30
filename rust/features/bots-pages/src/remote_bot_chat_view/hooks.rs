//! What the host draws or does for a paired Bot's chat.

use std::rc::Rc;

use aiden_ui::{Pal, Type};
use rune::El;

/// Host callback that renders the Bot's header avatar (with photo if present) given `working: bool`.
pub type RemoteBotAvatarRenderer = Rc<dyn Fn(bool) -> El>;

/// Host callback that renders a message body as Markdown given `(row_key, markdown_source, pal, typo)`.
pub type RemoteBotMarkdownRenderer<'a> = Rc<dyn Fn(&str, &str, &Pal, &Type) -> El + 'a>;

/// [`RemoteBotChatHooks`] that borrow nothing.
pub type RemoteBotChatViewHooks = RemoteBotChatHooks<'static>;

/// Host-supplied rendering hooks for [`super::remote_bot_chat_view_with_hooks`] (avatar/photo and Markdown).
#[derive(Clone, Default)]
pub struct RemoteBotChatHooks<'a> {
    /// Renders the Bot's header avatar (with photo if present) given `working: bool`.
    pub render_avatar: Option<RemoteBotAvatarRenderer>,
    /// Renders a message body as Markdown given `(row_key, markdown_source, pal, typo)`.
    pub render_markdown: Option<RemoteBotMarkdownRenderer<'a>>,
    /// The Bot's face on the cards that wait for the person.
    pub face: Option<crate::look::FaceView>,
    /// Whether the activity marks may move.
    pub moves: bool,
    /// Room at the header's left and right; the window's buttons can need more than the plain page.
    pub header_pads: Option<(f32, f32)>,
    /// The host answers a waiting approval's keys for its whole window, so the view leaves them.
    pub host_answers_keys: bool,
}
