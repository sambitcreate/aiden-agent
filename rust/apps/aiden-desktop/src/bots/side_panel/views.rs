//! The panel's Settings and the views that open under a Back button.

use std::rc::Rc;

use aiden_feature_bots_pages::computer_section::{BotComputerSectionView, bot_computer_section};
use aiden_feature_bots_pages::learning_page::{bot_learning_failed, bot_learning_sections};
use aiden_feature_bots_pages::memory_page::{
    BotMemoryAction, BotMemoryProps, MemoryPageEdits, bot_memory_dialog, bot_memory_page,
};
use aiden_feature_bots_pages::open_work_page::{
    BotOpenWorkAction, BotOpenWorkHandlers, BotOpenWorkProps, OpenWorkEditField, bot_open_work_content,
    bot_open_work_evidence_dialog,
};
use aiden_feature_bots_pages::panel_fields::{PanelLook, SelectAccess};
use aiden_feature_bots_pages::peers::{BotPeerDialogAction, BotPeerManagerProps, bot_peer_manager_dialogs};
use aiden_ui::{Pal, Type};
use rune::{El, text};

use super::super::panel::BotPanelPart;
use super::super::ui;
use super::overview::read_of;
use crate::app::App;
use crate::hosts::kit;

/// Which list is open.
fn select(s: &App) -> SelectAccess<'_, App> {
    (&s.bots_ui.panel_select, |app: &mut App| &mut app.bots_ui.panel_select)
}

fn act_on_memory() -> aiden_feature_bots_pages::ActionCallback<App, BotMemoryAction> {
    Rc::new(ui::handle_bot_memory_action)
}

fn act_on_open_work() -> aiden_feature_bots_pages::ActionCallback<App, BotOpenWorkAction> {
    Rc::new(ui::handle_bot_open_work_action)
}

/// The dialogs the view `id` shows over the window.
pub(super) fn dialogs(s: &App, id: &str) -> Vec<El> {
    let bots = &s.bots_ui;
    let (p, t, m) = kit(s);
    let look = PanelLook { m: &m, p: &p, t: &t };
    match id {
        "memory" => {
            let edits: (&MemoryPageEdits, fn(&mut App) -> &mut MemoryPageEdits) =
                (&bots.memory_edits, |app: &mut App| &mut app.bots_ui.memory_edits);
            let busy = bots.saving.is_some();
            bot_memory_dialog(&bots.memory_page, edits, busy, s.viewport(), &act_on_memory(), look)
                .into_iter()
                .collect()
        }
        "open_work" => {
            let evidence = bot_open_work_evidence_dialog(&bots.open_work_page, s.viewport(), &act_on_open_work(), look);
            evidence.into_iter().collect()
        }
        "peers" => bot_peer_manager_dialogs(
            &BotPeerManagerProps {
                state: &bots.peers_manager,
                saved_changes: &bots.peers_pending,
                description: (&bots.peer_description, |app: &mut App| &mut app.bots_ui.peer_description),
                select: select(s),
                opener: Some("ba-peers".to_owned()),
                viewport: s.viewport(),
                on_action: Rc::new(|app: &mut App, action: BotPeerDialogAction| {
                    ui::handle_bot_peer_action(app, action);
                }),
            },
            look,
        ),
        _ => Vec::new(),
    }
}

/// Fills `body` with the view `id`.
pub(super) fn view(s: &App, id: &str, mut body: El, p: &Pal, t: &Type) -> El {
    match id {
        "settings" => body = body.child(super::settings::view(s, p, t)),
        "browser" => {
            // Until the panel follows the Bot, the shared panel is still the chat's.
            body = if s.bot_browser_workspace() == Some(s.bots_ui.browser_tab.workspace_id.as_str()) {
                body.child(aiden_feature_browser::browser_panel(s))
            } else {
                body.items_center()
                    .justify_center()
                    .child(text("Opening browser…").role("status").font(t.small).color(p.text2))
            };
        }
        "computer" => {
            if s.bots_ui.computer_tab.computer.is_some() {
                body = body.child(super::super::computer_screen::tab_view(s, p, t));
            } else {
                body = body.child(bot_computer_section::<App>(
                    &s.bots_ui.computer_section,
                    &super::super::computers::section_actions(),
                    BotComputerSectionView { viewport: s.viewport(), m: &kit(s).2, p, t },
                ));
            }
        }
        "routines" => body = body.child(super::routines::view(s, p, t)),
        "memory" => {
            let (loading, failed) = read_of(s, BotPanelPart::Memory);
            body = body.child(bot_memory_page::<App>(
                &BotMemoryProps {
                    state: &s.bots_ui.memory_page,
                    loading,
                    failed,
                    select: select(s),
                    on_action: &act_on_memory(),
                },
                PanelLook { m: &kit(s).2, p, t },
            ));
        }
        "learning" => {
            let (loading, failed) = read_of(s, BotPanelPart::Learning);
            if failed {
                return body.child(bot_learning_failed::<App>(
                    |app: &mut App| {
                        super::overview::read_again(app, BotPanelPart::Learning);
                        app.sync();
                    },
                    p,
                    t,
                ));
            }
            body = body.child(bot_learning_sections::<App>(
                &s.bots_ui.chat_pane.bot_name,
                (!loading).then_some(&s.bots_ui.learning_overview),
                Rc::new(|app: &mut App, lesson_id: String| {
                    ui::change_bot(app, "bots:lessons:remove", BotPanelPart::Learning, |bot_id| {
                        ui::learning_remove_payload(bot_id, &lesson_id)
                    });
                    app.sync();
                }),
                Rc::new(|app: &mut App, change_id: String| {
                    ui::change_bot(app, "bots:learning:undo", BotPanelPart::Learning, |bot_id| {
                        ui::learning_undo_payload(bot_id, &change_id)
                    });
                    app.sync();
                }),
                p,
                t,
            ));
        }
        "open_work" => {
            let (loading, failed) = read_of(s, BotPanelPart::OpenWork);
            let props = BotOpenWorkProps {
                bot_name: &s.bots_ui.chat_pane.bot_name,
                state: &s.bots_ui.open_work_page,
                pending: &s.bots_ui.open_work_pending,
                loading,
                failed,
                busy: s.bots_ui.saving.is_some() || s.bots_ui.side_panel.awaits(BotPanelPart::OpenWork),
                edits: (&s.bots_ui.open_work_edits, |app: &mut App| &mut app.bots_ui.open_work_edits),
                select: select(s),
            };
            let handlers = BotOpenWorkHandlers {
                on_action: act_on_open_work(),
                on_field: Rc::new(|app: &mut App, (field, value): (OpenWorkEditField, String)| {
                    if let Some(editor) = &mut app.bots_ui.open_work_page.editor {
                        match field {
                            OpenWorkEditField::Title => editor.set_title(&value),
                            OpenWorkEditField::Note => editor.set_note(&value),
                            OpenWorkEditField::WaitingReason => editor.set_waiting_reason(&value),
                        }
                    }
                    app.sync();
                }),
            };
            body = body.child(bot_open_work_content::<App>(&props, &handlers, PanelLook { m: &kit(s).2, p, t }));
        }
        _ => {}
    }
    body
}
