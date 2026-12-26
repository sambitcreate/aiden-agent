//! Find in chat for a Bot on this computer (`useChatFind(botId)` in `bot-chat-pane.tsx`): the same
//! bar as a workspace chat's, over the Bot's conversation.

use std::cell::Cell;
use std::rc::Rc;

use aiden_feature_bots_pages::chat_pane_view::TranscriptOverlay;
use aiden_feature_transcript::chat_find_bar::{self, ChatFindUi, FindBarPort, FindPaint, match_highlight_key};
use aiden_ui::pal::Pal;
use aiden_ui::typo::Type;
use rune::{El, Tx, col};

use super::ui::{DesktopBotsRoute, parse_bots_route};
use crate::app::App;

/// The scroller the matches are in.
const TRANSCRIPT: &str = "bcp-transcript";

/// The find bar of the Bot chat it was opened in.
#[derive(Default)]
pub struct BotFind {
    ui: ChatFindUi,
    bot_id: String,
    /// The matches in the conversation as it was last drawn.
    seen: Rc<Cell<usize>>,
}

/// The bar's side of the chat.
struct BotChatFind;

impl FindBarPort<App> for BotChatFind {
    fn find(app: &mut App) -> &mut ChatFindUi {
        &mut app.bots_ui.find.ui
    }

    /// The conversation is drawn whole, so the first match is there as soon as it is painted.
    fn query_changed(app: &mut App, tx: &mut Tx) {
        app.bots_ui.find.ui.current = 0;
        if !app.bots_ui.find.ui.query.text.trim().is_empty() {
            tx.scroll_center_in_instant(TRANSCRIPT, match_highlight_key(0));
        }
    }

    fn step(app: &mut App, direction: isize, tx: &mut Tx) {
        let find = &mut app.bots_ui.find;
        let (total, current) = (find.seen.get() as isize, find.ui.current as isize);
        if total == 0 {
            return;
        }
        find.ui.current = (current + direction).rem_euclid(total) as usize;
        tx.scroll_center_in_instant(TRANSCRIPT, match_highlight_key(find.ui.current));
    }
}

/// `chat.find` in the chat of `bot_id`: opens the bar, or goes back to its box.
pub(crate) fn open(app: &mut App, bot_id: &str, tx: &mut Tx) {
    let find = &mut app.bots_ui.find;
    if find.bot_id != bot_id {
        *find = BotFind { bot_id: bot_id.to_owned(), ..BotFind::default() };
    }
    find.ui.open(tx);
}

/// Paints the matches over the conversation and puts the open bar at its top right.
pub(super) fn over_transcript(app: &App, p: &Pal, t: &Type) -> TranscriptOverlay {
    let find = &app.bots_ui.find;
    let shown = find.ui.open && find.bot_id == app.bots_ui.chat_pane.bot_id;
    let ui = shown.then(|| find.ui.clone());
    let (seen, p, t) = (find.seen.clone(), *p, *t);
    Rc::new(move |transcript: El| {
        // The frame is always there: the conversation keeps its place when the bar opens.
        let frame = col().key("bcp-transcript-frame").w_full().min_w(0.0).min_h(0.0).grow(1.0);
        let Some(mut ui) = ui.clone() else { return frame.child(transcript) };
        let mut transcript = transcript;
        ui.total = 0;
        if let Some(painter) = FindPaint::row(&ui.query.text, &p, 0, ui.current) {
            transcript = painter.paint(transcript);
            ui.total = painter.next_match();
        }
        seen.set(ui.total);
        let bar = chat_find_bar::bar::<App, BotChatFind>(&ui, &p, &t);
        frame.child(transcript).children(bar.map(|bar| bar.pin(None, Some(8.0), Some(12.0), None).paint_order(2)))
    })
}

/// Leaving the chat forgets the bar, and a match that went away gives way to the last one left.
/// Returns whether anything changed.
pub(crate) fn poll(app: &mut App) -> bool {
    if !app.bots_ui.find.ui.open {
        return false;
    }
    let here = parse_bots_route(&app.route().path());
    let find = &mut app.bots_ui.find;
    if !matches!(here, Some(DesktopBotsRoute::Bot { bot_id }) if bot_id == find.bot_id) {
        *find = BotFind::default();
        return true;
    }
    let last = find.seen.get().saturating_sub(1);
    let changed = find.ui.current > last;
    find.ui.current = find.ui.current.min(last);
    changed
}
