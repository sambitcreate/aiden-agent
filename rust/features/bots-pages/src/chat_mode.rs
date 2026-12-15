//! Bot chat composer surfaces configuration (`renderer/main/bots/bot-chat-mode.ts`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, TextEdit, col, edit_access, el, row, text, text_input};

/// Which composer chrome surfaces are visible (`ComposerSurfaces`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposerSurfaces {
    pub attachments: bool,
    pub slash_commands: bool,
    pub local_context: bool,
}

/// Standard local chat composer surfaces (`LOCAL_COMPOSER_SURFACES`).
pub const LOCAL_COMPOSER_SURFACES: ComposerSurfaces =
    ComposerSurfaces { attachments: true, slash_commands: true, local_context: true };

/// Bot chat composer surfaces (`BOT_CHAT_COMPOSER_SURFACES`):
/// keeps attachments, voice, Stop and busy Steer/Queue; hides workspace/Git/approvals bar
/// and slash palette (rename, fork, side questions, export).
pub const BOT_CHAT_COMPOSER_SURFACES: ComposerSurfaces =
    ComposerSurfaces { attachments: true, slash_commands: false, local_context: false };

/// Built-in local slash command names hidden in Bot chat mode.
pub const LOCAL_SLASH_COMMANDS: &[&str] = &["Rename chat", "Fork from a turn", "Ask a side question", "Export chat"];

/// Returns the slash palette options visible for a given `ComposerSurfaces` and draft text.
pub fn composer_slash_options(surfaces: ComposerSurfaces, draft: &str) -> Vec<&'static str> {
    if !surfaces.slash_commands || !draft.starts_with('/') {
        return Vec::new();
    }
    let query = draft.trim_start_matches('/').to_ascii_lowercase();
    LOCAL_SLASH_COMMANDS
        .iter()
        .copied()
        .filter(|cmd| query.is_empty() || cmd.to_ascii_lowercase().contains(&query))
        .collect()
}

/// Renders the Bot-mode vs Local-mode composer toolbar surface controls (`bot-chat-mode.test.tsx`).
///
/// The text field is a real [`text_input`] backed by `draft_edit`; typing routes its text through
/// `on_draft_change` so the slash palette follows what the person typed.
#[allow(clippy::too_many_arguments, reason = "mirrors the React Composer props the test drives")]
pub fn bot_mode_composer_bar<S: 'static>(
    surfaces: ComposerSurfaces,
    draft_edit: &TextEdit,
    draft: &str,
    access: fn(&mut S) -> &mut TextEdit,
    on_draft_change: crate::ActionCallback<S, String>,
    approvals_label: &str,
    p: &Pal,
    t: &Type,
) -> El {
    let mut actions = row().items_center().gap(6.0);
    if surfaces.local_context {
        actions = actions.child(
            Button::<()>::new("composer-approvals", format!("Approvals: {approvals_label}"))
                .size(Size::Small)
                .variant(Variant::Transparent)
                .build(p, t),
        );
    }
    if surfaces.attachments {
        actions = actions.child(
            Button::<()>::new("composer-attach", "Attach files or images")
                .icon(&aiden_icons::lucide::PAPERCLIP)
                .icon_only()
                .size(Size::Small)
                .variant(Variant::Transparent)
                .build(p, t),
        );
    }
    actions = actions
        .child(
            Button::<()>::new("composer-voice", "Start voice input")
                .icon(&aiden_icons::lucide::MIC)
                .icon_only()
                .size(Size::Small)
                .variant(Variant::Transparent)
                .build(p, t),
        )
        .child(
            Button::<()>::new("composer-send", "Send message")
                .icon(&aiden_icons::lucide::ARROW_UP)
                .icon_only()
                .size(Size::Small)
                .variant(Variant::Filled)
                .build(p, t),
        );

    let mut root = col().gap(4.0);
    let options = composer_slash_options(surfaces, draft);
    if !options.is_empty() {
        let mut palette = col().key("composer-slash-palette").gap(2.0);
        for (i, opt) in options.iter().enumerate() {
            palette = palette.child(
                el().key(format!("slash-opt-{i}"))
                    .role("option")
                    .label((*opt).to_owned())
                    .child(text((*opt).to_owned()).font(t.small).color(p.text)),
            );
        }
        root = root.child(palette);
    }
    let input = text_input(draft_edit, t.regular)
        .key("composer-textbox")
        .label("Message")
        .placeholder("Message".to_owned(), p.text2)
        .color(p.text)
        .on_edit(edit_access(access))
        .on_input_change(move |s: &mut S, _tx| {
            let text = access(s).text.clone();
            on_draft_change(s, text);
        });
    root.child(input).child(actions)
}
