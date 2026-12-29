//! Open a Bot…: the Bots by name, and what each is for.

use std::collections::HashMap;

use aiden_icons::lucide;
use aiden_shared::text_match::MatchRange;

use super::{Candidate, PaletteAction, PaletteItem, rank};
use crate::app::App;

pub(super) fn rows(s: &App, query: &str, ranges: &mut HashMap<String, Vec<MatchRange>>) -> Vec<PaletteItem> {
    let rows = s.bots_ui.cached_bots.iter().map(|bot| {
        let mut item = PaletteItem::new(format!("bot:{}", bot.id), &bot.name, PaletteAction::OpenBot(bot.id.clone()));
        let purpose = bot.description.as_deref().unwrap_or_default();
        item.secondary = (!purpose.is_empty()).then(|| purpose.to_owned());
        item.glyph = Some(&lucide::BOT);
        Candidate::new(item, &[purpose])
    });
    rank(rows.collect(), query, ranges)
}
