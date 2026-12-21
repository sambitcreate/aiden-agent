//! `NewChatHeadline` (`new-chat-headline.tsx`).

use aiden_theme::generated::RADII;
use aiden_ui::{Pal, Type};
use rune::{El, HasPopup, Span, TextStyle, Tx, row, text};

use crate::WorkspaceEntry;

/// The new-chat headline: "What should we build in {name}?" with the name as a menu button
/// when the workspace can change here; "What’s on your mind?" for Scratch and No workspace
/// chats; "What would you like to work on?" with no workspace.
///
/// React renders it as one inline run at the inherited 14/21 regular step (the story's
/// `text-large` is not a defined utility) with the name `font-semibold text-primary underline
/// decoration-tertiary rounded-md px-0.5 hover:bg-list-hover`; as a button the name keeps the
/// inherited weight (`button { font: inherit }` outranks the utility).
pub fn new_chat_headline<S: 'static>(
    workspace: Option<&WorkspaceEntry>,
    workspaces: &[WorkspaceEntry],
    on_choose: Option<fn(&mut S, &mut Tx)>,
    p: &Pal,
    t: &Type,
) -> El {
    // The body inherits the case's `line-height: 1.5` (21 at 14 pt); Rune's regular step is 20.
    let body = TextStyle { line_height: 21.0, ..t.regular };
    let name_style = TextStyle { line_height: 21.0, ..t.semibold };
    let line = |s: &str| text(s.to_owned()).key("new-chat-headline").font(body).color(p.text);
    let Some(w) = workspace else { return line("What would you like to work on?") };
    if w.scratch || w.no_workspace {
        return line("What’s on your mind?");
    }
    let shown = aiden_shared::workspace_name::workspace_display_name(
        &w.id,
        &w.name,
        workspaces.iter().map(|peer| (peer.id.as_str(), peer.name.as_str())),
    );
    let semibold = |name: &str| vec![Span::new(0, name.len()).weight(600.0)];
    let name: El = match on_choose {
        Some(f) => text(shown.clone())
            .key("new-chat-headline-workspace")
            .role("button")
            .label(shown.clone())
            .has_popup(HasPopup::Dialog)
            .focusable(true)
            // `font-semibold` loses to `styles.css`'s unlayered `button { font: inherit }`, so
            // React draws the button's name at the inherited regular weight.
            .font(body)
            .color(p.text)
            .spans(vec![Span::new(0, shown.len()).underline(p.text3)])
            .px(2.0)
            .radius(RADII.sm)
            .hover_fill(p.list_hover)
            .on_press(move |s: &mut S, tx: &mut Tx| f(s, tx)),
        None => text(shown.clone()).font(name_style).color(p.text).spans(semibold(&shown)),
    };
    row()
        .key("new-chat-headline")
        .items_center()
        .child(text("What should we build in ").font(body).color(p.text))
        .child(name)
        .child(text("?").font(body).color(p.text))
}
