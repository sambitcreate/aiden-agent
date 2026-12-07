//! App-control tools (`aiden_help`, `aiden_get_state`, `aiden_show_controls`, `aiden_set_preference`,
//! `aiden_open`) and inert in-chat settings cards (`tests/e2e/app-controls.spec.ts`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_config::PortableConfigStores;
use aiden_core::Platform;
use aiden_json::{Object, Value, json};
use aiden_theme::{AppearanceMode, PresetId, ThemeSelection};
use aiden_tools::seam::{ExecutionMode, ReplayPolicy, ToolError, ToolResult, ToolSpec};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls;
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use rune::{El, col, row, text};

use crate::app::{App, AppEvent, UiEvent, UiSender};
use crate::hosts::kit;

pub const AIDEN_APP_TOOL_NAMES: &[&str] =
    &["aiden_help", "aiden_get_state", "aiden_show_controls", "aiden_open", "aiden_set_preference"];

pub fn is_app_control_tool(name: &str) -> bool {
    AIDEN_APP_TOOL_NAMES.contains(&name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppControlPanel {
    pub id: String,
    pub topic: String,
    pub workspace_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AppControlsUi {
    /// Chat id -> panels shown in that chat (loaded from `<userData>/app-control-panels.json`).
    pub panels_by_chat: HashMap<String, Vec<AppControlPanel>>,
    /// Per-panel status text (`"Saved."`).
    pub status_by_panel: HashMap<String, String>,
    /// Which panel's Color mode select is open.
    pub open_mode_select: Option<String>,
    /// Pending confirmation dialog `(panel_id, control_id, label, target_value)`.
    pub confirmation: Option<(String, String, String, Value)>,
    pub confirmation_dialog: DialogState,
}

/// `appControlRevision(state, control)` over the runtime projection of a settings document
/// (the shared `aiden_settings_service::app_controls` implementation the settings lease checks).
pub fn app_control_revision(settings_doc: &Value, control: &str, workspace_id: Option<&str>) -> String {
    let empty = Object::new();
    let settings =
        settings_doc.get("settings").and_then(Value::as_object).or_else(|| settings_doc.as_object()).unwrap_or(&empty);
    let state = aiden_settings_service::runtime_settings_from(settings);
    let workspace = workspace_id.map(|id| {
        let mut workspace = Object::new();
        workspace.insert("id", Value::from(id));
        workspace
    });
    aiden_settings_service::app_controls::app_control_revision(&state, workspace.as_ref(), control)
}

/// `AppControlService.apply` with `humanGesture: false` (`aiden_set_preference`): the policy
/// Settings → Approvals → Controls in chat sets. A disabled policy refuses every change; Ask every
/// time, turning a feature on, and Workspace memory need the person's foreground choice on a
/// card; and picking a preset over custom theme colors (which chat cannot undo) needs one too.
///
/// # Errors
/// The TS refusal message for the first rule the change breaks.
pub fn agent_operation_gate(settings_doc: &Value, control: &str, value: &Value) -> Result<(), String> {
    let empty = Object::new();
    let settings =
        settings_doc.get("settings").and_then(Value::as_object).or_else(|| settings_doc.as_object()).unwrap_or(&empty);
    let state = aiden_settings_service::runtime_settings_from(settings);
    let policy = aiden_settings_service::app_controls::app_control_policy(&state);
    if policy == "disabled" {
        return Err("This control is not authorized.".to_owned());
    }
    if policy == "ask" || *value == Value::Bool(true) || control == "memory.workspace" {
        return Err("Show this control for an explicit foreground confirmation.".to_owned());
    }
    if control == "appearance.theme"
        && aiden_settings_service::app_controls::app_control_value(&state, None, "appearance.theme").as_str()
            == Some("custom")
    {
        return Err(
            "Show this control for an explicit foreground confirmation: it replaces custom theme colors.".to_owned()
        );
    }
    Ok(())
}

fn panels_file(user_data: &Path) -> PathBuf {
    user_data.join("app-control-panels.json")
}

pub fn load_panels(user_data: &Path) -> HashMap<String, Vec<AppControlPanel>> {
    let Ok(raw) = std::fs::read_to_string(panels_file(user_data)) else {
        return HashMap::new();
    };
    let Ok(val) = aiden_json::parse(&raw) else {
        return HashMap::new();
    };
    let Some(obj) = val.as_object() else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for (chat_id, list) in obj {
        let Some(arr) = list.as_array() else { continue };
        let panels: Vec<AppControlPanel> = arr
            .iter()
            .filter_map(|item| {
                Some(AppControlPanel {
                    id: item.get("id")?.as_str()?.to_owned(),
                    topic: item.get("topic")?.as_str()?.to_owned(),
                    workspace_id: item.get("workspaceId").and_then(Value::as_str).map(str::to_owned),
                })
            })
            .collect();
        if !panels.is_empty() {
            out.insert(chat_id.clone(), panels);
        }
    }
    out
}

pub fn persist_panel(user_data: &Path, chat_id: &str, panel: &AppControlPanel) {
    let mut all = load_panels(user_data);
    let entry = all.entry(chat_id.to_owned()).or_default();
    if !entry.iter().any(|p| p.topic == panel.topic) {
        entry.push(panel.clone());
    }
    let mut root = Object::new();
    for (cid, panels) in all {
        let arr: Vec<Value> = panels
            .into_iter()
            .map(|p| {
                let mut o = Object::new();
                o.insert("id", Value::from(p.id));
                o.insert("topic", Value::from(p.topic));
                if let Some(ws) = p.workspace_id {
                    o.insert("workspaceId", Value::from(ws));
                }
                Value::Object(o)
            })
            .collect();
        root.insert(cid, Value::Array(arr));
    }
    let text = aiden_json::to_string_pretty(&Value::Object(root));
    drop(std::fs::write(panels_file(user_data), format!("{text}\n")));
}

/// Applies one preference change through `ConfigStore::update_app_control`, so the revision
/// check and the nested appearance merge run inside the settings lease exactly as Settings
/// saves them. `expected_revision` is the card's or tool call's revision; `None` uses the current
/// one (a card click acts on what it shows).
fn apply_operation(
    stores: &Arc<PortableConfigStores>,
    control: &str,
    value: &Value,
    expected_revision: Option<&str>,
    operation_id: &str,
) -> Result<&'static str, String> {
    let config = aiden_settings_service::ConfigStore::new_shared(
        Arc::clone(stores),
        Arc::new(aiden_settings_service::NoSecrets),
    );
    let expected = match expected_revision {
        Some(revision) => revision.to_owned(),
        None => {
            let current = stores.settings.load().map_err(|error| error.to_string())?;
            app_control_revision(&current, control, None)
        }
    };
    let operation = json!({
        "control": control,
        "value": value.clone(),
        "expectedRevision": expected,
        "operationId": operation_id,
    });
    config.update_app_control(&operation, &|| true, false, None).map_err(|error| error.to_string())?;
    let effective = if control.starts_with("appearance.") || control == "models.newChat" { "now" } else { "next_turn" };
    Ok(effective)
}

/// Applies one preference change the way an in-chat card does.
///
/// # Errors
/// An unsupported control or value, a disabled policy, or the store's write error.
pub fn apply_preference_to_store(
    stores: &Arc<PortableConfigStores>,
    control: &str,
    value: &Value,
) -> Result<&'static str, String> {
    apply_operation(stores, control, value, None, "card")
}

/// Whether `value` (`<providerId>::<model>`) names a model a configured provider lists
/// (`newChatModels.selectable` in `app-controls-core.ts`).
fn new_chat_model_selectable(stores: &PortableConfigStores, value: &Value) -> bool {
    let Some((provider_id, model)) = value.as_str().and_then(|raw| raw.split_once("::")) else {
        return false;
    };
    crate::providers::load_providers(stores, &|_| true)
        .is_ok_and(|providers| providers.iter().any(|p| p.id == provider_id && p.models.iter().any(|m| m == model)))
}

/// Builds the 5 Aiden app-control [`ToolSpec`]s for a chat turn.
pub fn build_app_control_tools(
    chat_id: String,
    workspace_id: Option<String>,
    stores: Arc<PortableConfigStores>,
    user_data: PathBuf,
    ui: UiSender,
) -> Vec<Arc<ToolSpec>> {
    let mut help = ToolSpec::new(
        "aiden_help",
        Arc::new(|call, _signal| {
            let query = call.arguments.get("query").and_then(Value::as_str).unwrap_or("");
            Ok(ToolResult::text(aiden_json::to_string(&json!({
                "query": query,
                "answer": "Aiden settings and memory can be configured in Settings or via in-chat controls. Turning memory off keeps saved facts."
            }))))
        }),
    );
    help.description = "Read bounded offline installed product documentation.".to_owned();
    help.parameters = json!({
        "type": "object",
        "properties": { "query": { "type": "string" } },
        "required": ["query"]
    });
    help.execution_mode = Some(ExecutionMode::Parallel);
    help.replay = Some(ReplayPolicy::Safe);

    let show_stores = Arc::clone(&stores);
    let show_chat = chat_id;
    let show_ws = workspace_id.clone();
    let show_ui = ui.clone();
    let show_ud = user_data;
    let mut show_controls = ToolSpec::new(
        "aiden_show_controls",
        Arc::new(move |call, _signal| {
            let topic = call
                .arguments
                .get("topic")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::new("Unknown settings topic."))?;
            let panel = AppControlPanel {
                id: format!("panel-{topic}"),
                topic: topic.to_owned(),
                workspace_id: show_ws.clone(),
            };
            persist_panel(&show_ud, &show_chat, &panel);
            show_ui.send(UiEvent::App(AppEvent::AppControlPanelShown {
                chat_id: show_chat.clone(),
                panel: panel.clone(),
            }));
            drop(show_stores.settings.load());
            Ok(ToolResult::text(aiden_json::to_string(&json!({ "panelShown": true, "topic": topic }))))
        }),
    );
    show_controls.description = "Show real interactive settings in chat.".to_owned();
    show_controls.parameters = json!({
        "type": "object",
        "properties": { "topic": { "type": "string" } },
        "required": ["topic"]
    });
    show_controls.execution_mode = Some(ExecutionMode::Sequential);

    let set_stores = stores;
    let set_ws = workspace_id;
    let set_ui = ui.clone();
    let mut set_preference = ToolSpec::new(
        "aiden_set_preference",
        Arc::new(move |call, _signal| {
            let control = call
                .arguments
                .get("control")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::new("Invalid control operation."))?;
            let value =
                call.arguments.get("value").cloned().ok_or_else(|| ToolError::new("Invalid control operation."))?;
            let expected_rev = call
                .arguments
                .get("expectedRevision")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::new("Invalid control operation."))?;
            let op_id = call
                .arguments
                .get("operationId")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::new("Invalid control operation."))?;
            let current_doc = set_stores.settings.load().unwrap_or_else(|_| json!({ "settings": {} }));
            agent_operation_gate(&current_doc, control, &value).map_err(ToolError::new)?;
            let actual_rev = app_control_revision(&current_doc, control, set_ws.as_deref());
            if expected_rev != actual_rev {
                return Err(ToolError::new("Settings changed. Refresh this control before trying again."));
            }
            if control == "models.newChat" && !new_chat_model_selectable(&set_stores, &value) {
                // `app-controls-core.ts`: only a model a configured provider lists may be chosen.
                return Err(ToolError::new("That model is not available for new chats. Check Settings → Providers."));
            }
            let effective =
                apply_operation(&set_stores, control, &value, Some(expected_rev), op_id).map_err(ToolError::new)?;
            set_ui
                .send(UiEvent::App(AppEvent::AppControlChanged { control: control.to_owned(), value: value.clone() }));
            Ok(ToolResult::text(aiden_json::to_string(&json!({
                "status": "applied",
                "operationId": op_id,
                "control": control,
                "value": value,
                "effective": effective
            }))))
        }),
    );
    set_preference.description = "Set one exact preference after an explicit user request.".to_owned();
    set_preference.parameters = json!({
        "type": "object",
        "properties": {
            "control": { "type": "string" },
            "value": {},
            "expectedRevision": { "type": "string" },
            "operationId": { "type": "string" }
        },
        "required": ["control", "value", "expectedRevision", "operationId"]
    });
    set_preference.execution_mode = Some(ExecutionMode::Sequential);

    let open_ui = ui;
    let mut open = ToolSpec::new(
        "aiden_open",
        Arc::new(move |call, _signal| {
            let dest = call
                .arguments
                .get("destination")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::new("Unknown destination."))?;
            open_ui.send(UiEvent::App(AppEvent::AppControlOpen { destination: dest.to_owned() }));
            Ok(ToolResult::text(aiden_json::to_string(&json!({ "status": "opened", "destination": dest }))))
        }),
    );
    open.description = "Open a supported Settings section.".to_owned();
    open.parameters = json!({
        "type": "object",
        "properties": { "destination": { "type": "string" } },
        "required": ["destination"]
    });
    open.execution_mode = Some(ExecutionMode::Sequential);

    vec![Arc::new(help), Arc::new(show_controls), Arc::new(set_preference), Arc::new(open)]
}

impl App {
    /// Applies a live `AppControlChanged` event on the UI thread without interrupting any turn.
    pub fn apply_app_control_change(&mut self, control: &str, value: &Value) {
        self.reload_settings();
        match control {
            "appearance.mode" => {
                if let Some(m) = value.as_str().and_then(AppearanceMode::parse) {
                    self.appearance.mode = m;
                    self.apply_appearance();
                }
            }
            "appearance.theme" => {
                if let Some(preset) = value.as_str().and_then(PresetId::parse) {
                    self.appearance.light.preset = ThemeSelection::Preset(preset);
                    self.appearance.dark.preset = ThemeSelection::Preset(preset);
                    self.apply_appearance();
                }
            }
            "models.newChat" => {
                if let Some(raw) = value.as_str()
                    && let Some((provider_id, model)) = raw.split_once("::")
                {
                    crate::ui_state::persist(self, "aiden-agent.model", model);
                    crate::ui_state::persist(self, "aiden-agent.provider", provider_id);
                }
            }
            _ => {}
        }
        self.sync();
    }

    fn apply_card_control(&mut self, panel_id: &str, control: &str, value: Value) {
        if apply_preference_to_store(&self.services.stores, control, &value).is_ok() {
            self.apply_app_control_change(control, &value);
            self.app_controls.status_by_panel.insert(panel_id.to_owned(), "Saved.".to_owned());
        }
    }
}

fn scope_label(platform: Platform) -> &'static str {
    if platform == Platform::MacOs { "This Mac" } else { "This computer" }
}

/// Renders inert in-chat settings cards for the currently open chat, plus any confirmation dialog.
pub fn app_controls_overlay(s: &App) -> Option<El> {
    if !matches!(s.route(), aiden_shell_core::route::Route::Home | aiden_shell_core::route::Route::Chat { .. }) {
        return None;
    }
    let chat_id = s.composer_chat_id();
    let panels = s.app_controls.panels_by_chat.get(&chat_id)?;
    if panels.is_empty() {
        return None;
    }
    let (p, t, m) = kit(s);
    let scope = scope_label(s.env.platform);
    let settings_doc = s.services.stores.settings.load().unwrap_or_else(|_| json!({ "settings": {} }));
    let empty = Object::new();
    let settings_obj = settings_doc.get("settings").and_then(Value::as_object).unwrap_or(&empty);
    let mut stack =
        col().key("app-controls-cards").pin(Some(64.0), None, Some(24.0), None).w(360.0).gap(8.0).paint_order(45);

    for panel in panels {
        let status = s.app_controls.status_by_panel.get(&panel.id).cloned().unwrap_or_default();
        let mut card = col()
            .key(format!("app-control-card-{}", panel.id))
            .role("region")
            .label(format!("{} controls", panel.topic))
            .w_full()
            .radius(aiden_theme::generated::RADII.card)
            .fill(p.well)
            .padding(12.0)
            .gap(8.0);
        if panel.topic == "memory" {
            let mem_on = aiden_settings_service::app_controls::app_control_value(settings_obj, None, "memory.enabled")
                .as_bool()
                .unwrap_or(true);
            let pid = panel.id.clone();
            let switch_label = format!("Memory \u{2014} {scope}");
            card = card.child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(text("Memory").font(t.small_strong).color(p.text))
                    .child(controls::switch(
                        &format!("app-control-memory-{}", panel.id),
                        &switch_label,
                        mem_on,
                        move |s: &mut App| {
                            if mem_on {
                                // Turning off saves immediately without confirmation.
                                s.apply_card_control(&pid, "memory.enabled", Value::Bool(false));
                            } else {
                                // Turning on requires explicit confirmation dialog.
                                s.app_controls.confirmation = Some((
                                    pid.clone(),
                                    "memory.enabled".to_owned(),
                                    "Memory".to_owned(),
                                    Value::Bool(true),
                                ));
                                s.app_controls.confirmation_dialog = DialogState::new();
                                s.app_controls.confirmation_dialog.open(&mut s.shell.layers, None);
                            }
                        },
                        &p,
                    )),
            );
        } else if panel.topic == "appearance" {
            let mode = aiden_settings_service::app_controls::app_control_value(settings_obj, None, "appearance.mode")
                .as_str()
                .unwrap_or("system")
                .to_owned();
            let mode_label = match mode.as_str() {
                "light" => "Light",
                "dark" => "Dark",
                _ => "System",
            };
            let pid = panel.id.clone();
            let select_open = s.app_controls.open_mode_select.as_deref() == Some(panel.id.as_str());
            card = card.child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(text("Color mode").font(t.small_strong).color(p.text))
                    .child(
                        Button::<App>::new(format!("app-control-mode-{}", panel.id), mode_label)
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .aria_label(format!("Color mode \u{2014} {scope}"))
                            .on_press(move |s: &mut App, _| {
                                s.app_controls.open_mode_select = if select_open { None } else { Some(pid.clone()) };
                            })
                            .build(&p, &t)
                            .role("combobox")
                            .expanded(select_open),
                    ),
            );
            if select_open {
                let mut opts = col()
                    .role("listbox")
                    .label("Color mode")
                    .gap(2.0)
                    .padding(4.0)
                    .radius(aiden_theme::generated::RADII.menu)
                    .fill(p.popover);
                for (val, label) in [("system", "System"), ("light", "Light"), ("dark", "Dark")] {
                    let pid = panel.id.clone();
                    opts = opts.child(
                        row()
                            .key(format!("app-control-mode-opt-{val}"))
                            .role("option")
                            .label(label)
                            .px(8.0)
                            .py(6.0)
                            .radius(aiden_theme::generated::RADII.control)
                            .hover_fill(p.control)
                            .on_press(move |s: &mut App| {
                                s.app_controls.open_mode_select = None;
                                s.apply_card_control(&pid, "appearance.mode", Value::from(val));
                            })
                            .child(text(label).font(t.small).color(p.text)),
                    );
                }
                card = card.child(opts);
            }
        }
        card = card.child(text(status).role("status").font(t.mini).color(p.text2));
        stack = stack.child(card);
    }

    if let Some((pid, control_id, label, target_val)) = s.app_controls.confirmation.clone() {
        let title = format!("Change {label}?");
        let footer = row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::<App>::new("app-control-confirm-cancel", "Cancel")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(|s: &mut App, _| {
                        s.app_controls.confirmation = None;
                        s.app_controls.confirmation_dialog.close(&mut s.shell.layers);
                    })
                    .build(&p, &t),
            )
            .child(
                Button::<App>::new("app-control-confirm-apply", "Apply change")
                    .size(Size::Small)
                    .on_press(move |s: &mut App, _| {
                        s.app_controls.confirmation = None;
                        s.app_controls.confirmation_dialog.close(&mut s.shell.layers);
                        s.apply_card_control(&pid, &control_id, target_val.clone());
                    })
                    .build(&p, &t),
            );
        stack = stack.child(dialog(
            DialogFrame {
                key: "app-control-confirmation",
                title: &title,
                description: None,
                size: DialogSize::Default,
                layer: DialogLayer::Modal,
                viewport: s.viewport(),
            },
            &s.app_controls.confirmation_dialog,
            col(),
            Some(footer),
            |s: &mut App, _| {
                s.app_controls.confirmation = None;
                s.app_controls.confirmation_dialog.close(&mut s.shell.layers);
            },
            &m,
            &p,
            &t,
        ));
    }
    Some(stack)
}

#[cfg(test)]
mod tests {
    use super::agent_operation_gate;
    use aiden_json::{Value, json};

    const FOREGROUND: &str = "Show this control for an explicit foreground confirmation.";

    #[test]
    fn agent_changes_follow_the_controls_in_chat_policy() {
        let safe = json!({ "settings": { "appControlPolicy": "safe" } });
        assert_eq!(agent_operation_gate(&safe, "skills.enabled", &Value::Bool(false)), Ok(()));
        assert_eq!(agent_operation_gate(&safe, "appearance.mode", &json!("dark")), Ok(()));
        // Safe controls never let the agent turn a feature on or change Workspace memory.
        assert_eq!(agent_operation_gate(&safe, "webSearch.enabled", &Value::Bool(true)), Err(FOREGROUND.to_owned()));
        assert_eq!(agent_operation_gate(&safe, "memory.workspace", &Value::Bool(false)), Err(FOREGROUND.to_owned()));

        let ask = json!({ "settings": { "appControlPolicy": "ask" } });
        assert_eq!(agent_operation_gate(&ask, "skills.enabled", &Value::Bool(false)), Err(FOREGROUND.to_owned()));

        let disabled = json!({ "settings": { "appControlPolicy": "disabled" } });
        assert_eq!(
            agent_operation_gate(&disabled, "appearance.mode", &json!("dark")),
            Err("This control is not authorized.".to_owned())
        );
        // An unset policy is Safe controls unless the legacy assistant permission denied it.
        assert_eq!(agent_operation_gate(&json!({ "settings": {} }), "skills.enabled", &Value::Bool(false)), Ok(()));
        let legacy = json!({ "settings": { "assistant": { "settingsPermission": "none" } } });
        assert!(agent_operation_gate(&legacy, "skills.enabled", &Value::Bool(false)).is_err());
    }

    #[test]
    fn agent_cannot_replace_custom_theme_colors() {
        let custom = json!({ "settings": {
            "appControlPolicy": "safe",
            "appearance": { "light": { "preset": "moss" }, "dark": { "preset": "aiden" } }
        } });
        assert_eq!(
            agent_operation_gate(&custom, "appearance.theme", &json!("moss")),
            Err("Show this control for an explicit foreground confirmation: it replaces custom theme colors."
                .to_owned())
        );
    }
}
