//! `main/services/aiden-app-tools.ts`: the tools an agent uses to explain Aiden, show its settings in
//! chat and change the ones chat may change. Every turn declares the same five; what a paired device
//! cannot reach is refused when it is called.

use aiden_core::IdSource;
use aiden_json::{Object, Value, json};
use aiden_shared::app_controls::{APP_CONTROL_TOPICS, REMOTE_APP_CONTROL_TOPICS};
use aiden_shared::app_destinations::AIDEN_APP_DESTINATIONS;

use crate::app_controls::{
    AppControlOperation, parse_app_control_operation, topic_for_app_control, turns_a_capability_on,
};
use crate::app_controls_service::{AppControlContext, AppControlHost, AppControlsService};
use crate::app_help::read_aiden_help;

/// `AIDEN_APP_TOOL_NAMES`, in declaration order.
pub const AIDEN_APP_TOOL_NAMES: [&str; 5] =
    ["aiden_help", "aiden_get_state", "aiden_show_controls", "aiden_open", "aiden_set_preference"];

/// What this turn can reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppToolTurn {
    /// Someone at this computer asked, so settings can be read and changed.
    pub live_state: bool,
    /// A window asked, so there is a Settings page to open.
    pub can_open: bool,
}

/// `aidenAppToolUnavailableReason`: why `name` cannot run in this turn.
#[must_use]
pub fn aiden_app_tool_unavailable_reason(name: &str, args: &Value, turn: AppToolTurn) -> Option<String> {
    if !AIDEN_APP_TOOL_NAMES.contains(&name) {
        return None;
    }
    let panels = || REMOTE_APP_CONTROL_TOPICS.join(", ");
    if !turn.live_state {
        match name {
            "aiden_get_state" | "aiden_set_preference" | "aiden_open" => {
                return Some(format!(
                    "{name} is not available in this turn: the request came from a paired device. Open the chat on this computer to read or change settings, or show one of these panels: {}.",
                    panels()
                ));
            }
            "aiden_show_controls"
                if !topic_of(args).is_some_and(|topic| REMOTE_APP_CONTROL_TOPICS.contains(&topic)) =>
            {
                return Some(format!(
                    "This settings panel is not available in this turn: the request came from a paired device, which shows only these panels: {}.",
                    panels()
                ));
            }
            _ => {}
        }
    }
    (name == "aiden_open" && !turn.can_open).then(|| {
        "aiden_open is not available in this turn: no Aiden window asked, so there is no Settings page to open."
            .to_owned()
    })
}

fn topic_of(args: &Value) -> Option<&str> {
    args.get("topic").and_then(Value::as_str)
}

/// A tool as the model sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct AppToolDeclaration {
    pub name: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub parameters: Value,
    /// Reading again after a crash does no harm.
    pub replay_safe: bool,
}

fn one_of(values: &[&str]) -> Value {
    let literals = values.iter().map(|value| json!({ "type": "string", "const": *value })).collect();
    let mut out = Object::new();
    out.insert("anyOf", Value::Array(literals));
    Value::Object(out)
}

fn parameters(fields: Vec<(&str, Value)>) -> Value {
    let required = fields.iter().map(|(name, _)| Value::from(*name)).collect();
    let mut properties = Object::new();
    for (name, schema) in fields {
        properties.insert(name, schema);
    }
    let mut out = Object::new();
    out.insert("type", "object".into());
    out.insert("required", Value::Array(required));
    out.insert("properties", Value::Object(properties));
    Value::Object(out)
}

/// What `createAidenAppTools` declares, the same in every turn.
#[must_use]
pub fn aiden_app_tool_declarations() -> Vec<AppToolDeclaration> {
    let string = || json!({ "type": "string" });
    vec![
        AppToolDeclaration {
            name: "aiden_help",
            label: "Aiden help",
            description: "Read bounded offline installed product documentation. Use for questions about Aiden, its agent, features, privacy or settings.",
            parameters: parameters(vec![("query", json!({ "type": "string", "maxLength": 256 }))]),
            replay_safe: true,
        },
        AppToolDeclaration {
            name: "aiden_get_state",
            label: "Aiden settings",
            description: "Read real current preferences and their exact target/scope, availability and app control policy.",
            parameters: parameters(vec![("topic", one_of(&APP_CONTROL_TOPICS))]),
            replay_safe: true,
        },
        AppToolDeclaration {
            name: "aiden_show_controls",
            label: "Show Aiden controls",
            description: "Show real interactive settings in chat. Use when users ask to see settings or how to configure a feature. Displaying a panel changes nothing.",
            parameters: parameters(vec![("topic", one_of(&APP_CONTROL_TOPICS))]),
            replay_safe: false,
        },
        AppToolDeclaration {
            name: "aiden_open",
            label: "Open Aiden settings",
            description: "Open a supported Settings section in the Aiden Agent window that asked. Report opened only after the renderer confirms navigation. This grants no feature or OS permission.",
            parameters: parameters(vec![("destination", one_of(AIDEN_APP_DESTINATIONS))]),
            replay_safe: false,
        },
        AppToolDeclaration {
            name: "aiden_set_preference",
            label: "Change Aiden preference",
            description: "Set one exact preference after an explicit user request and a fresh aiden_get_state read. Workspace Memory, enablement or Ask policy needs a foreground control click. Do not toggle by guessing or widen workspace/host scope.",
            parameters: parameters(vec![
                ("control", string()),
                ("value", json!({ "anyOf": [{ "type": "string" }, { "type": "boolean" }] })),
                ("expectedRevision", string()),
                ("operationId", string()),
            ]),
            replay_safe: false,
        },
    ]
}

/// A card to show in the reply (`AppControlPanel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppControlPanel {
    pub id: String,
    pub topic: String,
    pub workspace_id: Option<String>,
    /// What an app that cannot draw the card says instead.
    pub fallback: String,
}

impl AppControlPanel {
    /// The card as the reply's `appPanels` keeps it.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("version", 1.into());
        out.insert("id", self.id.as_str().into());
        out.insert("topic", self.topic.as_str().into());
        if let Some(workspace) = &self.workspace_id {
            out.insert("workspaceId", workspace.as_str().into());
        }
        out.insert("fallback", self.fallback.as_str().into());
        Value::Object(out)
    }
}

/// The chat a call came from.
pub trait AppToolChat {
    /// Puts `panel` into the reply.
    ///
    /// # Errors
    /// The reply has no room for another one.
    fn present(&self, panel: AppControlPanel) -> Result<(), String>;
    /// Opens a Settings section in the window that asked; the tool result.
    ///
    /// # Errors
    /// The window is gone.
    fn open(&self, destination: &str) -> Result<Value, String>;
    /// What `aiden_get_state` adds about this turn.
    fn runtime(&self) -> Option<Value> {
        None
    }
}

/// `createAidenAppTools`: the five tools over one turn.
pub struct AidenAppTools<'a, H> {
    pub service: &'a AppControlsService<H>,
    pub context: AppControlContext<'a>,
    pub turn: AppToolTurn,
    pub chat: &'a dyn AppToolChat,
    pub ids: &'a dyn IdSource,
}

impl<H: AppControlHost> AidenAppTools<'_, H> {
    /// Runs the call and returns the result the model reads.
    ///
    /// # Errors
    /// Why the call was refused.
    pub fn execute(&self, name: &str, args: &Value) -> Result<Value, String> {
        if let Some(reason) = aiden_app_tool_unavailable_reason(name, args, self.turn) {
            return Err(reason);
        }
        match name {
            "aiden_help" => {
                let query = args.get("query").and_then(Value::as_str);
                read_aiden_help(query.ok_or("Use a product topic or a short search query.")?)
                    .map(|help| help.to_value())
            }
            "aiden_get_state" => {
                let topic = topic_of(args).ok_or("Unknown settings topic.")?;
                let mut state = self.service.snapshot(topic, &self.context)?.to_object();
                if let Some(runtime) = self.chat.runtime() {
                    state.insert("runtime", runtime);
                }
                Ok(Value::Object(state))
            }
            "aiden_show_controls" => self.show_controls(args),
            "aiden_open" => {
                let destination = args.get("destination").and_then(Value::as_str);
                match destination.filter(|destination| AIDEN_APP_DESTINATIONS.contains(destination)) {
                    Some(destination) => self.chat.open(destination),
                    None => Err("Unknown Aiden destination.".to_owned()),
                }
            }
            "aiden_set_preference" => self.set_preference(args),
            _ => Err(format!("Unknown tool {name}.")),
        }
    }

    fn show_controls(&self, args: &Value) -> Result<Value, String> {
        let topic = topic_of(args)
            .filter(|topic| APP_CONTROL_TOPICS.contains(topic) && (self.context.is_current)())
            .ok_or("Settings panel is unavailable.")?;
        let snapshot = if self.turn.live_state {
            self.service.snapshot(topic, &self.context)?.to_object()
        } else {
            // A paired device reads the values itself.
            let mut out = Object::new();
            out.insert("title", "Aiden settings".into());
            out.insert("target", self.context.target.into());
            out
        };
        let text = |key: &str| snapshot.get(key).and_then(Value::as_str).unwrap_or_default();
        let fallback = format!(
            "{} — {}. Ask Aiden about these settings or use the app's Settings page.",
            text("title"),
            text("target")
        );
        self.chat.present(self.panel(topic, fallback))?;
        let mut out = Object::new();
        out.insert("panelShown", true.into());
        for (key, value) in &snapshot {
            out.insert(key.clone(), value.clone());
        }
        Ok(Value::Object(out))
    }

    fn set_preference(&self, args: &Value) -> Result<Value, String> {
        if !(self.context.is_current)() {
            return Err("Change cancelled.".to_owned());
        }
        let operation = parse_app_control_operation(args)?;
        // Changing workspace memory waits for every running reply, and this call is part of one: it
        // could never finish, so the person makes the change on a card.
        if operation.control == "memory.workspace" {
            if self.context.workspace_id.is_none() {
                return Err("Select an existing workspace first.".to_owned());
            }
            self.service.snapshot("memory", &self.context)?;
            let fallback = "Use Workspace memory controls to confirm this change on your computer.";
            self.chat.present(self.panel("memory", fallback.to_owned()))?;
            return Ok(json!({
                "status": "foreground_required",
                "panelShown": true,
                "reason": "Change Workspace memory through the foreground control so the active agent can settle before saving.",
            }));
        }
        if let Some(shown) = self.click_to_confirm(&operation)? {
            return Ok(shown);
        }
        let context = AppControlContext { human_gesture: false, ..self.context };
        self.service.apply(args, &context).map(|receipt| receipt.to_value())
    }

    /// Puts the card in the reply at once when only the person's click can make this change, so the
    /// agent needs no second call. `None` when the service answers itself.
    fn click_to_confirm(&self, operation: &AppControlOperation) -> Result<Option<Value>, String> {
        let control = operation.control.as_str();
        let topic = topic_for_app_control(control);
        let snapshot = self.service.snapshot(topic, &self.context)?;
        let reason = match snapshot.policy {
            "ask" => "App controls are set to Ask every time. Shown the control card for one-click confirmation.",
            "safe" if turns_a_capability_on(control, &operation.value) => {
                "Enabling this capability requires a foreground click. Shown the control card for one-click confirmation."
            }
            _ => return Ok(None),
        };
        let offered = snapshot.rows.iter().find(|row| row.id == control).is_some_and(|row| {
            let listed = || {
                let options = row.options.iter().flatten();
                options.into_iter().any(|option| Some(option.value.as_str()) == operation.value.as_str())
            };
            row.disabled_reason.is_none() && row.value != operation.value && (control != "models.newChat" || listed())
        });
        if !offered {
            return Ok(None);
        }
        let fallback = format!("{} — {}. Click the control to confirm this change.", snapshot.title, snapshot.target);
        self.chat.present(self.panel(topic, fallback))?;
        let mut out = Object::new();
        out.insert("status", "foreground_required".into());
        out.insert("panelShown", true.into());
        out.insert("control", control.into());
        out.insert("requestedValue", operation.value.clone());
        out.insert("reason", reason.into());
        Ok(Some(Value::Object(out)))
    }

    fn panel(&self, topic: &str, fallback: String) -> AppControlPanel {
        AppControlPanel {
            id: self.ids.uuid(),
            topic: topic.to_owned(),
            workspace_id: self.context.workspace_id.map(str::to_owned),
            fallback,
        }
    }
}
