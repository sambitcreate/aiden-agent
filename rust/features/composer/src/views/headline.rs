//! `NewChatHeadline` (`new-chat-headline.tsx`).

use aiden_theme::generated::RADII;
use aiden_ui::{Pal, Type};
use rune::{El, HasPopup, Span, TextStyle, Tx, el, row, text};

use crate::WorkspaceEntry;

/// The new-chat headline: "What should we build in {name}?" with the name as a menu button
/// when the workspace can change here; "What’s on your mind?" for Scratch and No workspace
/// chats; "What would you like to work on?" with no workspace.
///
/// React renders it as one inline run in the text around it (`body`: a chat's `EmptyState` title
/// is the medium `strong` step, ui-core.tsx:383) with the name `font-semibold text-primary
/// underline decoration-tertiary rounded-md px-0.5 hover:bg-list-hover`; as a button the name
/// keeps the inherited weight (`button { font: inherit }` outranks the utility).
pub fn new_chat_headline<S: 'static>(
    workspace: Option<&WorkspaceEntry>,
    workspaces: &[WorkspaceEntry],
    on_choose: Option<fn(&mut S, &mut Tx)>,
    body: TextStyle,
    p: &Pal,
    t: &Type,
) -> El {
    let name_style = TextStyle { line_height: body.line_height, ..t.semibold };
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
        Some(f) => row()
            .key("new-chat-headline-workspace")
            .role("button")
            .label(shown.clone())
            .has_popup(HasPopup::Dialog)
            .focusable(true)
            .px(2.0)
            .radius(RADII.sm)
            .hover_fill(p.list_hover)
            .on_press(move |s: &mut S, tx: &mut Tx| f(s, tx))
            .child(text(shown).font(body).color(p.text))
            .child(underline(body, p)),
        None => text(shown.clone()).font(name_style).color(p.text).spans(semibold(&shown)),
    };
    row()
        .key("new-chat-headline")
        .items_center()
        .child(text("What should we build in ").font(body).color(p.text))
        .child(name)
        .child(text("?").font(body).color(p.text))
}

/// `underline decoration-1 underline-offset-4`: a 1 px line 4 px under the baseline. Rune draws a
/// span's underline at the font's own place, which cuts through the descenders.
fn underline(font: TextStyle, p: &Pal) -> El {
    // The system font's ascent and descent for one unit of size.
    const ASCENT: f32 = 0.967;
    const DESCENT: f32 = 0.241;
    let half_leading = (font.line_height - font.size * (ASCENT + DESCENT)) / 2.0;
    let top = half_leading + font.size * ASCENT + 4.0;
    el().pin(Some(2.0), Some(top), Some(2.0), None).h(1.0).fill(p.text3)
}
