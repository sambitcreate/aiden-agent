//! The menu of a Bot's row: under its ••• button, or where the person right-clicked.

use super::*;

pub(super) fn view<S: 'static>(m: BotSidebarMount<S>, s: &BotSidebarState, look: &Look) -> Option<El> {
    let open = s.menu.as_ref()?;
    let bot_id = open.bot_id.clone();
    let mut entries = Vec::new();
    let mut actions = Vec::new();
    for item in s.menu_items_for(&open.bot_id) {
        let mut row = MenuItem::new(&format!("item-{}", item.action.id()), &item.label);
        row = row.icon(item.action.icon(s.is_pinned(&open.bot_id)));
        if item.action == BotMenuAction::Delete {
            entries.push(MenuEntry::Separator);
            row = row.tone(MenuTone::StatusRed);
        }
        actions.push((row.id.clone(), item.action));
        entries.push(MenuEntry::Item(row));
    }
    let handlers = m.menu(
        move |s, id| {
            if let Some((_, action)) = actions.iter().find(|(entry, _)| entry == id) {
                s.perform_row_action(&bot_id, *action);
            }
        },
        |s| s.menu.as_mut().map(|menu| &mut menu.highlighted),
        BotSidebarState::close_menu,
    );
    let shown = menu(MENU_KEY, &open.trigger, &entries, open.highlighted, handlers, &look.m, &look.p, &look.t);
    if let Some((x, y)) = open.at {
        let point = [x as f32, y as f32, 0.0, 0.0];
        return Some(shown.focusable(true).anchored_rect(point, Side::Bottom, Align::Start, 0.0));
    }
    let align = if open.trigger == more_key(&open.bot_id) { Align::End } else { Align::Start };
    Some(shown.focusable(true).anchored(open.trigger.clone(), Side::Bottom, align, 6.0))
}
