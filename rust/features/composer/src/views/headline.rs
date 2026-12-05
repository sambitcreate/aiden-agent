//! `NewChatHeadline` (`new-chat-headline.tsx`).

use aiden_theme::generated::RADII;
use aiden_ui::{Pal, Type};
use rune::{El, HasPopup, Span, Tx, row, text};

use crate::WorkspaceEntry;

/// The new-chat headline: "What should we build in {name}?" with the name as a menu button
/// when the workspace can change here; "What’s on your mind?" for Scratch and No workspace
/// chats; "What would you like to work on?" with no workspace.
///
/// It is `EmptyState`'s title (`<Text variant="strong">`: the strong step, weight 500, primary
/// ink). The name is `font-semibold text-primary underline decoration-tertiary rounded-md
/// px-0.5 hover:bg-list-hover`.
pub fn new_chat_headline<S: 'static>(
    workspace: Option<&WorkspaceEntry>,
    on_choose: Option<fn(&mut S, &mut Tx)>,
    p: &Pal,
    t: &Type,
) -> El {
    let line = |s: &str| text(s.to_owned()).key("new-chat-headline").font(t.strong).color(p.text);
    let Some(w) = workspace else { return line("What would you like to work on?") };
    if w.scratch || w.no_workspace {
        return line("What’s on your mind?");
    }
    let semibold = |name: &str| vec![Span::new(0, name.len()).weight(600.0)];
    let name: El = match on_choose {
        Some(f) => text(w.name.clone())
            .key("new-chat-headline-workspace")
            .role("button")
            .label(w.name.clone())
            .has_popup(HasPopup::Dialog)
            .focusable(true)
            .font(t.strong)
            .color(p.text)
            .spans(vec![Span::new(0, w.name.len()).weight(600.0).underline(p.text3)])
            .px(2.0)
            .radius(RADII.sm)
            .hover_fill(p.list_hover)
            .on_press_tx(move |s: &mut S, tx| f(s, tx)),
        None => text(w.name.clone()).font(t.strong).color(p.text).spans(semibold(&w.name)),
    };
    row()
        .key("new-chat-headline")
        .label(format!("What should we build in {}?", w.name))
        .items_center()
        .child(text("What should we build in ").font(t.strong).color(p.text))
        .child(name)
        .child(text("?").font(t.strong).color(p.text))
}
