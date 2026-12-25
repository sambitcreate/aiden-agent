//! The panel's Settings and the views that open under a Back button.

use std::rc::Rc;

use aiden_browser::types::BrowserHoldReason;
use aiden_feature_bots::bot_model_picker::{BotModelPickerProps, ModelPickerProvider, bot_model_picker};
use aiden_feature_bots_pages::advanced::{BotAdvancedAction, bot_advanced_view_with_edits};
use aiden_feature_bots_pages::browser_tab::{
    BotBrowserToolbarAction, BrowserPanelVariant as BotBrowserVariant, bot_browser_panel_with_actions,
};
use aiden_feature_bots_pages::computer_section::{BotComputerSectionView, bot_computer_section};
use aiden_feature_bots_pages::connector_watches::{
    ConnectorWatchAction, ConnectorWatchEdit, bot_connector_watches_view_with_edits,
};
use aiden_feature_bots_pages::event_routines::{
    BotEventRoutineAction, EventRoutineEditorChange, bot_event_routines_view_with_edits,
};
use aiden_feature_bots_pages::health_section::bot_health_group;
use aiden_feature_bots_pages::interruptions_page::{BotInterruptions, bot_interruptions_fields};
use aiden_feature_bots_pages::learning_page::bot_learning_sections;
use aiden_feature_bots_pages::memory_page::{BotMemoryAction, bot_memory_page_with_edits};
use aiden_feature_bots_pages::open_work_page::{
    BotOpenWorkAction, OpenWorkEditField, bot_open_work_content_with_edits,
};
use aiden_feature_bots_pages::peers::{BotPeerDialogAction, bot_peer_manager_dialog_with_edits};
use aiden_feature_bots_pages::routine_models::{BotRoutineModelUiAction, bot_routine_model_dialog_with_picker};
use aiden_feature_bots_pages::routines::{
    BotRoutinesAction, RoutineEditorChange, RoutineEditorDraft, bot_routines_view_with_edits,
};
use aiden_feature_bots_pages::wake_ups::{bot_routines_with_wake_ups_list, bot_self_wake_ups_switch};
use aiden_feature_browser::browser_hold_notice;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, col, el, text};

use super::super::panel::BotPanelPart;
use super::super::ui;
use crate::app::App;
use crate::hosts::kit;

/// Fills `body` with the view `id`.
pub(super) fn view(s: &App, id: &str, mut body: El, p: &Pal, t: &Type) -> El {
    match id {
        "settings" => {
            body = body.child(bot_advanced_view_with_edits::<App>(
                &s.bots_ui.advanced,
                &s.bots_ui.advanced_edits,
                |app: &mut App| &mut app.bots_ui.advanced_edits,
                Rc::new(|app: &mut App, action: BotAdvancedAction| {
                    ui::handle_bot_advanced_action(app, action);
                }),
                p,
                t,
            ));
            if s.bots_ui.quiet_hours_open {
                let mut qh = col()
                    .key("ba-quiet-hours-dialog")
                    .role("dialog")
                    .label("Quiet hours")
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .padding(12.0)
                    .radius(aiden_theme::generated::RADII.card)
                    .fill(p.popover)
                    .border(1.0, p.border_field);
                for sh in p.elevation.popover {
                    qh = qh.box_shadow(aiden_ui::pal::to_shadow(sh));
                }
                body = body.child(
                    qh.child(bot_interruptions_fields::<App>(
                        &s.bots_ui.advanced.interruptions,
                        &s.bots_ui.quiet_hours_edits,
                        |app: &mut App| &mut app.bots_ui.quiet_hours_edits,
                        Rc::new(|app: &mut App, next: BotInterruptions| {
                            ui::save_interruptions(app, &next);
                            app.sync();
                        }),
                        p,
                        t,
                    ))
                    .child(
                        Button::new("ba-quiet-hours-done", "Done")
                            .size(Size::Small)
                            .on_press(|app: &mut App, _| {
                                app.bots_ui.quiet_hours_open = false;
                                app.sync();
                            })
                            .build(p, t),
                    ),
                );
            }
            // Real Bot model picker (`aiden_feature_bots::bot_model_picker`).
            let picker_catalog = s
                .services
                .bots
                .runtime
                .capability_catalog_snapshot()
                .map(|snap| aiden_feature_bots::bot_access_draft::BotCapabilityCatalog {
                    revision: snap.catalog.revision,
                    providers: snap
                        .catalog
                        .providers
                        .into_iter()
                        .map(|prov| {
                            aiden_feature_bots::bot_access_draft::BotProviderOption::new(
                                prov.id,
                                prov.label,
                                prov.available,
                                prov.models
                                    .into_iter()
                                    .map(|m| aiden_feature_bots::bot_access_draft::BotModelOption {
                                        id: m.id,
                                        label: m.label,
                                        available: m.available,
                                        supports_images: m.supports_images,
                                    })
                                    .collect(),
                            )
                        })
                        .collect(),
                    ..Default::default()
                })
                .unwrap_or_default();
            let providers: Vec<ModelPickerProvider> = picker_catalog
                .providers
                .iter()
                .map(|prov| ModelPickerProvider::new(prov.id.clone(), prov.label.clone()))
                .collect();
            let photos = s.bots_ui.picking_photo_model;
            let chosen = if photos { &s.bots_ui.photo_model_choice } else { &s.bots_ui.model_choice };
            let picker_props = BotModelPickerProps {
                catalog: &picker_catalog,
                label: if photos { "Model for photos" } else { "AI model" },
                provider_id: chosen.as_ref().map(|(provider, _)| provider.as_str()),
                model_id: chosen.as_ref().map(|(_, model)| model.as_str()),
                images_only: photos,
                recommended: None,
                disabled: false,
            };
            body = body.child(bot_model_picker(s, &picker_props, &providers, p, t));
            // Real Bot health section (`aiden_feature_bots_pages::health_section`).
            body = body.child(bot_health_group::<App>(
                s.bots_ui.health_report.as_ref(),
                s.bots_ui.health_status,
                s.bots_ui.health_checking,
                |app: &mut App, _| {
                    if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                        app.bots_ui.health_checking = true;
                        app.services.bots.check_health_async(&bot_id);
                    }
                    app.sync();
                },
                p,
                t,
            ));
            // Real Bot computer section (`aiden_feature_bots_pages::computer_section`).
            body = body.child(bot_computer_section::<App>(
                &s.bots_ui.computer_section,
                &super::super::computers::section_actions(),
                BotComputerSectionView { viewport: s.viewport(), m: &kit(s).2, p, t },
            ));
            body = body.child(
                Button::new("ba-disable-tool-btn", "Disable a tool")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .on_press(|app: &mut App, _| {
                        app.bots_ui.disable_tool_dialog_open = true;
                        app.sync();
                    })
                    .build(p, t),
            );
            if s.bots_ui.disable_tool_dialog_open {
                let mut dialog = col()
                    .key("ba-disable-tool-dialog")
                    .role("dialog")
                    .label("Disable a tool")
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .padding(10.0)
                    .radius(aiden_theme::generated::RADII.card)
                    .fill(p.popover)
                    .border(1.0, p.border_field);
                for sh in p.elevation.popover {
                    dialog = dialog.box_shadow(aiden_ui::pal::to_shadow(sh));
                }
                for tool_label in ["Run commands", "Web search", "Browser"] {
                    let tool = tool_label.to_owned();
                    dialog = dialog.child(
                        el().key(format!("ba-disable-opt-{tool_label}"))
                            .role("option")
                            .label(tool_label)
                            .focusable(true)
                            .px(8.0)
                            .py(6.0)
                            .radius(aiden_theme::generated::RADII.control)
                            .hover_fill(p.list_hover)
                            .on_press(move |app: &mut App| {
                                app.bots_ui.disable_tool_dialog_open = false;
                                ui::handle_bot_advanced_action(app, BotAdvancedAction::DisableTool(tool.clone()));
                            })
                            .child(text(tool_label).font(t.small).color(p.text)),
                    );
                }
                body = body.child(dialog);
            }
            body = body.children(super::super::spending::view(s, p, t));
            if s.bots_ui.advanced_saved_notice {
                body = body.child(text("Saved").font(t.small).color(p.text2));
            }
        }
        "browser" => {
            if let Some(held) = s.bots_ui.browser_tab.tabs.iter().find_map(|tab| tab.held_for_person.as_ref()) {
                let reason = match held.reason.as_str() {
                    "sign_in" => BrowserHoldReason::SignIn,
                    "handoff" => BrowserHoldReason::Handoff,
                    _ => BrowserHoldReason::Takeover,
                };
                let notice = browser_hold_notice(reason, Some(&s.bots_ui.browser_tab.bot_name));
                body = body.child(
                    el().key("bot-browser-hold-banner").role("status").child(text(notice).font(t.small).color(p.text2)),
                );
            }
            body = body.child(bot_browser_panel_with_actions::<App>(
                &s.bots_ui.browser_tab,
                BotBrowserVariant::Bot,
                Rc::new(|app: &mut App, action: BotBrowserToolbarAction| {
                    ui::handle_bot_browser_action(app, action);
                }),
                p,
                t,
            ));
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
        "routines" => {
            let bot_name = s.bots_ui.chat_pane.bot_name.as_str();
            let now_ms = s.now();
            body = body
                .child(bot_routines_view_with_edits::<App>(
                    bot_name,
                    Some(&s.bots_ui.routines),
                    s.bots_ui.routines_load_error,
                    &s.bots_ui.fixing_routines,
                    s.bots_ui.routine_editor.as_ref(),
                    &s.bots_ui.routine_editor_edits,
                    |app: &mut App| &mut app.bots_ui.routine_editor_edits,
                    Rc::new(|app: &mut App, action: BotRoutinesAction| {
                        ui::handle_bot_routines_action(app, action);
                    }),
                    Rc::new(|app: &mut App, change: RoutineEditorChange| {
                        ui::handle_routine_editor_change(app, change);
                    }),
                    Rc::new(|app: &mut App, (routine_id, routine_name): (String, String)| {
                        ui::open_routine_model_dialog(app, &routine_id, &routine_name);
                    }),
                    p,
                    t,
                ))
                .child(bot_event_routines_view_with_edits::<App>(
                    bot_name,
                    &s.bots_ui.event_routines,
                    s.bots_ui.event_routine_draft.as_ref(),
                    s.bots_ui.event_routine_shown_link.as_ref().map(|opt| opt.as_deref()),
                    now_ms,
                    &s.bots_ui.event_routine_edits,
                    |app: &mut App| &mut app.bots_ui.event_routine_edits,
                    Rc::new(|app: &mut App, action: BotEventRoutineAction| {
                        ui::handle_bot_event_routine_action(app, action);
                    }),
                    Rc::new(|app: &mut App, change: EventRoutineEditorChange| {
                        ui::handle_event_routine_editor_change(app, change);
                    }),
                    Rc::new(|app: &mut App, url: String| {
                        app.bots_ui.copy_next = Some(url);
                        app.sync();
                    }),
                    Rc::new(|app: &mut App, (routine_id, routine_name): (String, String)| {
                        ui::open_routine_model_dialog(app, &routine_id, &routine_name);
                    }),
                    p,
                    t,
                ))
                .child(bot_self_wake_ups_switch::<App>(
                    s.bots_ui.self_wake_ups_enabled,
                    Rc::new(|app: &mut App, enabled: bool| {
                        if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                            match app.services.bots.set_self_wake_ups(&bot_id, enabled) {
                                Ok(saved) => app.bots_ui.self_wake_ups_enabled = saved,
                                Err(error) => app.toast_error_now(&error, None),
                            }
                        }
                        app.sync();
                    }),
                    p,
                    t,
                ))
                .child(bot_routines_with_wake_ups_list::<App>(
                    &s.bots_ui.wake_ups,
                    now_ms,
                    &s.bots_ui.cancelled_wake_ups,
                    Rc::new(|app: &mut App, routine_id: String| {
                        if let Some(routine) =
                            app.bots_ui.routines.iter().find(|routine| routine.id == routine_id).cloned()
                        {
                            app.bots_ui.routine_editor =
                                Some(RoutineEditorDraft::from_existing(&routine, ui::local_today(app)));
                            app.bots_ui.routine_editor_edits.sync(app.bots_ui.routine_editor.as_ref());
                        }
                        app.sync();
                    }),
                    Rc::new(|app: &mut App, wake_up_id: String| {
                        if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                            app.services.bots.cancel_wake_up_async(&bot_id, wake_up_id);
                        }
                    }),
                    p,
                    t,
                ));
            body = body.child(bot_connector_watches_view_with_edits::<App>(
                &s.bots_ui.connector_watches,
                s.bots_ui.pending_connector_watch.as_ref(),
                &s.bots_ui.connector_watch_edits,
                |app: &mut App| &mut app.bots_ui.connector_watch_edits,
                Rc::new(|app: &mut App, action: ConnectorWatchAction| {
                    ui::handle_bot_connector_watch_action(app, action);
                }),
                Rc::new(|app: &mut App, edit: ConnectorWatchEdit| {
                    ui::handle_connector_watch_edit(app, edit);
                }),
                p,
                t,
            ));
        }
        "memory" => {
            body = body.child(bot_memory_page_with_edits::<App>(
                &s.bots_ui.memory_page,
                &s.bots_ui.memory_edits,
                |app: &mut App| &mut app.bots_ui.memory_edits,
                Rc::new(|app: &mut App, action: BotMemoryAction| {
                    ui::handle_bot_memory_action(app, action);
                }),
                p,
                t,
            ));
        }
        "learning" => {
            body = body.child(bot_learning_sections::<App>(
                &s.bots_ui.chat_pane.bot_name,
                Some(&s.bots_ui.learning_overview),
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
            body = body.child(bot_open_work_content_with_edits::<App>(
                &s.bots_ui.open_work_page,
                &s.bots_ui.open_work_pending,
                &s.bots_ui.open_work_edits,
                |app: &mut App| &mut app.bots_ui.open_work_edits,
                Rc::new(|app: &mut App, (field, value): (OpenWorkEditField, String)| {
                    if let Some(editor) = &mut app.bots_ui.open_work_page.editor {
                        match field {
                            OpenWorkEditField::Title => editor.set_title(&value),
                            OpenWorkEditField::Note => editor.set_note(&value),
                        }
                    }
                    app.sync();
                }),
                Rc::new(|app: &mut App, action: BotOpenWorkAction| {
                    ui::handle_bot_open_work_action(app, action);
                }),
                p,
                t,
            ));
        }
        "peers" => {
            body = body.child(bot_peer_manager_dialog_with_edits::<App>(
                &s.bots_ui.peers_manager,
                &s.bots_ui.peers_pending,
                &s.bots_ui.peer_exchanges,
                &s.bots_ui.peer_description,
                |app: &mut App| &mut app.bots_ui.peer_description,
                Rc::new(|app: &mut App, action: BotPeerDialogAction| {
                    ui::handle_bot_peer_action(app, action);
                }),
                p,
                t,
            ));
        }
        _ => {}
    }
    if let Some(dialog) = &s.bots_ui.routine_model_dialog {
        body = body.child(bot_routine_model_dialog_with_picker::<App>(
            dialog,
            &s.bots_ui.routine_model_pending,
            Rc::new(|app: &mut App, action: BotRoutineModelUiAction| {
                ui::handle_bot_routine_model_ui_action(app, action);
            }),
            p,
            t,
        ));
    }
    body
}
