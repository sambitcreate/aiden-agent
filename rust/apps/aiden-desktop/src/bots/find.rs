//! Find in chat for a Bot on this computer (`useChatFind(botId)` in `bot-chat-pane.tsx`): the same
//! bar as a workspace chat's, over the Bot's conversation.

use std::cell::RefCell;
use std::rc::Rc;

use aiden_feature_bots_pages::chat_pane_view::TranscriptOverlay;
use aiden_feature_transcript::chat_find_bar::{self, ChatFindUi, FindBarPort, FindPaint, match_highlight_key};
use aiden_transcript_core::chat_find::{CHAT_FIND_MATCH_LIMIT, find_text_matches};
use aiden_ui::pal::Pal;
use aiden_ui::typo::Type;
use rune::{El, Tx, col, el};

use super::ui::{DesktopBotsRoute, parse_bots_route};
use crate::app::App;

/// The scroller the matches are in.
const TRANSCRIPT: &str = "bcp-transcript";

/// The find bar of the Bot chat it was opened in.
#[derive(Default)]
pub struct BotFind {
    ui: ChatFindUi,
    bot_id: String,
    /// The matches in the conversation as it was last drawn: for each, the key of its row.
    seen: Rc<RefCell<Vec<Option<String>>>>,
}

/// The bar's side of the chat.
struct BotChatFind;

impl FindBarPort<App> for BotChatFind {
    fn find(app: &mut App) -> &mut ChatFindUi {
        &mut app.bots_ui.find.ui
    }

    fn query_changed(app: &mut App, tx: &mut Tx) {
        app.bots_ui.find.ui.current = 0;
        // Counts the matches of the new words, whose rows the scroll needs.
        drop(super::ui::bot_chat_pane_route_view(app, None));
        show_current(app, tx);
    }

    fn step(app: &mut App, direction: isize, tx: &mut Tx) {
        let find = &mut app.bots_ui.find;
        let total = find.seen.borrow().len();
        if total == 0 {
            return;
        }
        let current = find.ui.current.min(total - 1) as isize;
        find.ui.current = (current + direction).rem_euclid(total as isize) as usize;
        show_current(app, tx);
    }
}

/// Brings the current match into view. A row far from it is not laid out, so the row comes first and
/// then the match inside it.
fn show_current(app: &App, tx: &mut Tx) {
    let find = &app.bots_ui.find;
    let Some(row) = find.seen.borrow().get(find.ui.current).cloned() else { return };
    if let Some(row) = row {
        tx.scroll_center_in_instant(TRANSCRIPT, row);
    }
    tx.scroll_center_in_instant(TRANSCRIPT, match_highlight_key(find.ui.current));
}

/// `chat.find` in the chat of `bot_id`: opens the bar, or goes back to its box.
pub(crate) fn open(app: &mut App, bot_id: &str, tx: &mut Tx) {
    let find = &mut app.bots_ui.find;
    if find.bot_id != bot_id {
        *find = BotFind { bot_id: bot_id.to_owned(), ..BotFind::default() };
    }
    find.ui.open(tx);
}

/// How often `query` is in the conversation, up to the limit of the bar.
fn matches_in(transcript: &mut El, query: &str) -> usize {
    let mut total = 0;
    if !query.trim().is_empty() {
        *transcript = std::mem::replace(transcript, el()).highlight_texts(|text| {
            total += find_text_matches(text, query, CHAT_FIND_MATCH_LIMIT - total).len();
            None
        });
    }
    total
}

/// Whether the bar is open over the chat on show.
pub(super) fn is_open(app: &App) -> bool {
    let find = &app.bots_ui.find;
    find.ui.open && find.bot_id == app.bots_ui.chat_pane.bot_id
}

/// Paints the matches over the conversation and puts the open bar at its top right.
pub(super) fn over_transcript(app: &App, p: &Pal, t: &Type) -> TranscriptOverlay {
    let find = &app.bots_ui.find;
    let ui = is_open(app).then(|| find.ui.clone());
    let (seen, p, t) = (find.seen.clone(), *p, *t);
    Rc::new(move |transcript: El| {
        // The frame is always there: the conversation keeps its place when the bar opens.
        let frame = col().key("bcp-transcript-frame").w_full().min_w(0.0).min_h(0.0).grow(1.0);
        let Some(mut ui) = ui.clone() else { return frame.child(transcript) };
        let mut transcript = transcript;
        let total = matches_in(&mut transcript, &ui.query.text);
        // In a conversation that got shorter, a match that went away gives way to the last one left.
        ui.current = ui.current.min(total.saturating_sub(1));
        let mut matches = Vec::new();
        if let Some(painter) = FindPaint::row(&ui.query.text, &p, 0, ui.current) {
            for row in &mut transcript.children {
                let key = row.key_ref().map(str::to_owned);
                *row = painter.paint(std::mem::replace(row, el()));
                matches.resize(painter.next_match(), key);
            }
        }
        ui.total = matches.len();
        *seen.borrow_mut() = matches;
        let bar = chat_find_bar::bar::<App, BotChatFind>(&ui, &p, &t);
        frame.child(transcript).children(bar.map(|bar| bar.pin(None, Some(8.0), Some(12.0), None).paint_order(2)))
    })
}

/// Leaving the chat forgets the bar, so coming back doesn't open it again (`use-chat-find.tsx`).
pub(crate) fn route_changed(app: &mut App) {
    let here = parse_bots_route(&app.route().path());
    if !matches!(here, Some(DesktopBotsRoute::Bot { bot_id }) if bot_id == app.bots_ui.find.bot_id) {
        app.bots_ui.find = BotFind::default();
    }
}
