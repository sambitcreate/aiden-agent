//! Settings → Memory (`memory-settings.tsx`, `memory-facts-section.tsx`): the memory master
//! switch, the per-workspace fact list and its permanent-delete confirmation.

use std::rc::Rc;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls;
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, DialogState, MenuEntry, MenuHandlers, MenuItem, alert_dialog,
    dialog_footer, info_hint_content, info_hint_trigger, menu,
};
use aiden_ui::components::settings::FieldLayout;
use rune::{El, Tx, col, row, text};

use crate::widgets::{field, field_with_hint, settings_group};
use crate::{Look, SettingsHost};

/// The page body's key.
pub const MEMORY_PAGE_KEY: &str = "settings-memory-page";
/// The facts group.
pub const MEMORY_FACTS_KEY: &str = "settings-memory-facts";
/// The empty-list copy (`“Aiden hasn't saved anything in this workspace yet.”`).
pub const MEMORY_EMPTY_TEXT: &str = "Aiden hasn't saved anything in this workspace yet.";
/// The Workspaces group.
pub const MEMORY_WORKSPACES_KEY: &str = "settings-memory-workspaces";
/// The facts group's workspace `Select` trigger.
pub const MEMORY_WORKSPACE_SELECT_KEY: &str = "settings-memory-workspace";
/// The delete confirmation's key.
pub const MEMORY_DELETE_DIALOG_KEY: &str = "memory-delete-dialog";
/// The delete confirmation's title.
pub const MEMORY_DELETE_TITLE: &str = "Delete this memory?";

/// The body of the Memory page.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let workspaces = host.memory_workspaces();
    let selected = host
        .settings_ui()
        .memory_workspace
        .clone()
        .filter(|id| workspaces.iter().any(|workspace| &workspace.id == id))
        .or_else(|| workspaces.first().map(|workspace| workspace.id.clone()));

    let mut rows = Vec::new();
    if let Some(workspace) = selected.as_ref().and_then(|id| workspaces.iter().find(|w| &w.id == id)) {
        rows.push(field(
            "settings-memory-workspace-row",
            "Workspace",
            Some("Facts Aiden can recall in this workspace's chats."),
            workspace_select(host, &workspaces, &workspace.name, look),
            FieldLayout::Trailing,
            look,
        ));
        let facts = host.memory_facts(&workspace.id).unwrap_or_default();
        if facts.is_empty() {
            rows.push(
                col()
                    .key("settings-memory-empty")
                    .w_full()
                    .px(16.0)
                    .py(12.0)
                    .child(text(MEMORY_EMPTY_TEXT).font(t.small).color(p.text2)),
            );
        }
        for fact in facts {
            let key = format!("settings-memory-fact-{}", fact.id);
            let delete_key = format!("memory-delete-{}", fact.id);
            let label = format!("Delete memory: {}", fact.text);
            let workspace_id = workspace.id.clone();
            let fact_id = fact.id.clone();
            let fact_text = fact.text.clone();
            rows.push(
                row()
                    .key(key)
                    .role("group")
                    .label(fact.text.clone())
                    .w_full()
                    .items_center()
                    .px(16.0)
                    .py(12.0)
                    .min_h(64.0)
                    .gap(12.0)
                    .child(
                        col()
                            .min_w(0.0)
                            .grow(1.0)
                            .child(text(fact.text.clone()).font(t.regular).color(p.text).wrap())
                            .child(text(details(&fact)).font(t.small).color(p.text2).mt(2.0).wrap()),
                    )
                    .child(
                        Button::new(delete_key, "Delete")
                            .aria_label(label)
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .on_press(move |s: &mut H, _tx: &mut Tx| {
                                s.settings_ui_mut().memory_pending_delete = Some(crate::MemoryDeleteTarget {
                                    workspace_id: workspace_id.clone(),
                                    fact_id: fact_id.clone(),
                                    text: fact_text.clone(),
                                });
                            })
                            .build(p, t),
                    ),
            );
        }
    }

    let enabled = host
        .app_settings()
        .and_then(|settings| settings.extra.get("memoryEnabled"))
        .and_then(aiden_json::Value::as_bool)
        != Some(false);
    let controls_group = settings_group(
        "settings-memory-controls",
        "Memory controls",
        None,
        vec![field_with_hint(
            "settings-memory-global-row",
            "Use memory",
            Some(
                "Lets Aiden recall approved facts, suggest new facts during chats, and index conversation metadata for retrieval.",
            ),
            Some(global_memory_hint(host, look)),
            controls::switch(
                "settings-memory-global",
                "Use memory globally",
                enabled,
                move |s: &mut H| {
                    let _ = crate::save_banner::save_patch(
                        s,
                        "memory",
                        aiden_json::json!({ "memoryEnabled": !enabled }),
                        "Couldn't update memory settings.",
                        crate::save_banner::SaveOptions::non_optimistic(),
                    );
                },
                p,
            ),
            FieldLayout::Trailing,
            look,
        )],
        look,
    );

    let mut page = col()
        .key(MEMORY_PAGE_KEY)
        .w_full()
        .children(crate::save_banner::save_banner::<H>(host, "memory", 28.0, look))
        .child(controls_group)
        .child(workspaces_group(host, enabled, look));
    // Escape closes whichever Memory hint is open.
    page = page.on_key_preview(|s: &mut H, ev: &rune::KeyEvent, _tx: &mut Tx| {
        if ev.key != rune::Key::Escape {
            return false;
        }
        let ui = s.settings_ui_mut();
        if ui.memory_global_hint_open || ui.memory_workspaces_hint_open {
            ui.memory_global_hint_open = false;
            ui.memory_workspaces_hint_open = false;
            return true;
        }
        false
    });
    // `if (workspaces.length === 0) return null;`: no facts group and no footnote.
    if selected.is_none() {
        return page;
    }
    page = page.child(settings_group(MEMORY_FACTS_KEY, "What Aiden remembers", None, rows, look));
    page
        .child(
            text(
                "Deleting a memory removes it for good. Aiden can still see anything already in a chat, and it may suggest the fact again later. Bots keep their own memory in each Bot's page.",
            )
            .font(t.small)
            .color(p.text2)
            .mb(28.0)
            .px(4.0)
            .wrap(),
        )
}

/// The Memory page's "About turning memory off" hint key.
pub const MEMORY_GLOBAL_HINT_KEY: &str = "settings-memory-global-hint";
/// The copy behind the global memory switch.
pub const MEMORY_GLOBAL_HINT: &str = "Off stops memory tools, prompt context and new indexing. Approved facts stay on this device for when you turn it back on.";
/// The Workspaces group's "About workspace memory" hint key.
pub const MEMORY_WORKSPACES_HINT_KEY: &str = "settings-memory-workspaces-hint";
/// The Workspaces group's hint copy.
pub const MEMORY_WORKSPACES_HINT: &str =
    "These switches affect regular workspace chats. Bot memory has its own scope and follows Use memory.";

/// `InfoHint topic="turning memory off"` beside the "Use memory" field label.
fn global_memory_hint<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let open = host.settings_ui().memory_global_hint_open;
    let mut hint = row().items_center().gap(6.0).child(
        info_hint_trigger(MEMORY_GLOBAL_HINT_KEY, "turning memory off", open, &look.p).on_press(|s: &mut H| {
            let ui = &mut s.settings_ui_mut();
            ui.memory_global_hint_open = !ui.memory_global_hint_open;
        }),
    );
    if open {
        hint = hint.child(info_hint_content(
            "settings-memory-global-hint-content",
            MEMORY_GLOBAL_HINT_KEY,
            MEMORY_GLOBAL_HINT,
            &look.m,
            &look.p,
            &look.t,
        ));
    }
    hint
}

/// `InfoHint topic="workspace memory"` beside the Workspaces group title.
fn workspaces_memory_hint<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let open = host.settings_ui().memory_workspaces_hint_open;
    let mut hint = row().items_center().gap(6.0).child(
        info_hint_trigger(MEMORY_WORKSPACES_HINT_KEY, "workspace memory", open, &look.p).on_press(|s: &mut H| {
            let ui = &mut s.settings_ui_mut();
            ui.memory_workspaces_hint_open = !ui.memory_workspaces_hint_open;
        }),
    );
    if open {
        hint = hint.child(info_hint_content(
            "settings-memory-workspaces-hint-content",
            MEMORY_WORKSPACES_HINT_KEY,
            MEMORY_WORKSPACES_HINT,
            &look.m,
            &look.p,
            &look.t,
        ));
    }
    hint
}

/// `MemorySettings`' Workspaces group: one memory switch per workspace, disabled while the
/// global switch is off.
fn workspaces_group<H: SettingsHost + 'static>(host: &H, globally_enabled: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let workspaces = host.memory_workspace_switches();
    let rows: Vec<El> = if workspaces.is_empty() {
        vec![
            col()
                .key("settings-memory-no-workspaces")
                .w_full()
                .px(16.0)
                .py(16.0)
                .child(text("No workspaces yet.").font(t.small).color(p.text2)),
        ]
    } else {
        workspaces
            .into_iter()
            .map(|workspace| {
                let id = workspace.id.clone();
                let checked = workspace.memory_enabled;
                let label = format!("Use memory in {}", workspace.name);
                let key = format!("settings-memory-workspace-{}", workspace.id);
                let switch = if globally_enabled {
                    controls::switch(
                        &key,
                        &label,
                        checked,
                        move |s: &mut H| {
                            if let Err(message) = s.set_workspace_memory_enabled(&id, !checked) {
                                s.toast_error(&message, None);
                            }
                        },
                        p,
                    )
                } else {
                    controls::switch(&key, &label, checked, |_s: &mut H| {}, p)
                        .opacity(aiden_ui::components::DISABLED_OPACITY)
                        .disabled(true)
                };
                field(
                    &format!("{key}-row"),
                    &workspace.name,
                    Some(if globally_enabled {
                        "Use memory in this workspace's chats."
                    } else {
                        "Global memory is off; this preference will apply when it is turned back on."
                    }),
                    switch,
                    FieldLayout::Trailing,
                    look,
                )
            })
            .collect()
    };
    settings_group(MEMORY_WORKSPACES_KEY, "Workspaces", Some(workspaces_memory_hint(host, look)), rows, look)
}

/// The facts group's `Select` (`aria-label="Workspace to show memories for"`).
fn workspace_select<H: SettingsHost + 'static>(
    host: &H,
    workspaces: &[crate::MemoryWorkspaceView],
    value: &str,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let open = host.settings_ui().memory_workspace_menu_open;
    let trigger = select_trigger(
        MEMORY_WORKSPACE_SELECT_KEY,
        "Workspace to show memories for",
        value,
        open,
        (SelectSize::Small, false),
        |s: &mut H| {
            let ui = s.settings_ui_mut();
            ui.memory_workspace_menu_open = !ui.memory_workspace_menu_open;
            ui.select_highlight = None;
        },
        p,
        t,
    );
    // `className="max-w-56"`.
    let mut control = row().max_w(224.0).child(trigger);
    if open {
        let entries: Vec<MenuEntry> = workspaces
            .iter()
            .map(|workspace| MenuEntry::Radio {
                item: MenuItem::new(&workspace.id, &workspace.name),
                checked: workspace.name == value,
            })
            .collect();
        control = control.child(menu(
            &format!("{MEMORY_WORKSPACE_SELECT_KEY}-menu"),
            MEMORY_WORKSPACE_SELECT_KEY,
            &entries,
            host.settings_ui().select_highlight,
            MenuHandlers {
                select: Rc::new(|s: &mut H, id: &str, tx: &mut Tx| {
                    let ui = s.settings_ui_mut();
                    ui.memory_workspace = Some(id.to_owned());
                    ui.memory_workspace_menu_open = false;
                    ui.select_highlight = None;
                    tx.focus(MEMORY_WORKSPACE_SELECT_KEY, true);
                }),
                highlight: Rc::new(|s: &mut H, row: Option<usize>| s.settings_ui_mut().select_highlight = row),
                dismiss: Box::new(|s: &mut H, _tx: &mut Tx| {
                    s.settings_ui_mut().memory_workspace_menu_open = false;
                    s.settings_ui_mut().select_highlight = None;
                }),
            },
            &look.m,
            p,
            t,
        ));
    }
    control
}

/// `factDetails`: “Saved by you · Aug 22, 2025 · Always included · Until Sep 1, 2025”.
fn details(fact: &crate::MemoryFactView) -> String {
    let mut parts = vec![
        if fact.saved_by == "you" { "Saved by you".to_owned() } else { "Saved by Aiden".to_owned() },
        date(fact.updated_at),
    ];
    if fact.always_on {
        parts.push("Always included".to_owned());
    }
    if let Some(expires_at) = fact.expires_at {
        parts.push(format!("Until {}", date(expires_at)));
    }
    parts.join(" · ")
}

/// `Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", year: "numeric" })` in the
/// host locale's `en-US` shape (Aiden ships en-US copy; a localized Intl is a later milestone).
fn date(ms: i64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let seconds = ms.div_euclid(1_000);
    let days = seconds.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    let month = MONTHS[(month - 1) as usize];
    format!("{month} {day}, {year}")
}

/// The permanent-delete confirmation while one is pending.
pub fn delete_dialog<H: SettingsHost + 'static>(host: &H, look: &Look) -> Option<El> {
    let target = host.settings_ui().memory_pending_delete.clone()?;
    let (p, t) = (&look.p, &look.t);
    let mut state = DialogState::new();
    state.open = true;
    let description = format!("“{}” will be removed for good.", target.text);
    let footer = dialog_footer(
        DialogActions::<H> {
            key: MEMORY_DELETE_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Delete"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| dismiss_delete(s)),
            on_confirm: Box::new(|s: &mut H, _tx: &mut Tx| confirm_delete(s)),
        },
        &state,
        p,
        t,
    );
    Some(alert_dialog(
        AlertFrame {
            key: MEMORY_DELETE_DIALOG_KEY,
            title: MEMORY_DELETE_TITLE,
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width(), 800.0),
        },
        &state,
        None,
        footer,
        |s: &mut H, _tx: &mut Tx| dismiss_delete(s),
        &look.m,
        p,
        t,
    ))
}

fn dismiss_delete<H: SettingsHost + 'static>(host: &mut H) {
    host.settings_ui_mut().memory_pending_delete = None;
}

fn confirm_delete<H: SettingsHost + 'static>(host: &mut H) {
    let Some(target) = host.settings_ui().memory_pending_delete.clone() else { return };
    match host.delete_memory_fact(&target.workspace_id, &target.fact_id) {
        Ok(_) => {
            host.settings_ui_mut().memory_pending_delete = None;
            host.toast_success("Memory deleted.", None);
        }
        Err(_) => host.toast_error("Couldn't delete that memory. Try again.", None),
    }
}
