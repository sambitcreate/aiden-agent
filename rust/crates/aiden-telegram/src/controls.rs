//! Telegram-native operator controls: stable command catalog and pure inline-keyboard renderers.
//! Port of `main/services/telegram/telegram-controls.ts`.

use std::collections::BTreeMap;

use aiden_shared::js::{is_js_whitespace, trim};
use aiden_shared::model_visibility::is_model_hidden;

use crate::bot_api::{TelegramBotCommand, TelegramInlineKeyboardButton, TelegramInlineKeyboardMarkup};
use crate::markdown::slice_utf16_prefix;
use crate::queue::{QueueLane, QueuedTelegramTurn};
use crate::types::{TelegramActivityLevel, TelegramRenderingMode, TelegramVoiceMode};

/// First-class operator commands published via `setMyCommands`.
pub const TELEGRAM_COMMANDS: &[(&str, &str)] = &[
    ("start", "Open the Aiden operator menu"),
    ("steer", "Add guidance to the running response without stopping it"),
    ("interrupt", "Stop this turn and prioritize a replacement prompt"),
    ("new", "Compact a bound Bot conversation without replacing it"),
    ("compact", "Compact the current Aiden session"),
    ("next", "Stop this turn and run the next queued prompt"),
    ("continue", "Queue a continuation prompt"),
    ("abort", "Abort the active turn"),
    ("stop", "Abort the turn and clear the queue"),
    ("status", "Show runtime status and controls"),
    ("model", "Choose the Telegram model"),
    ("thinking", "Choose reasoning effort"),
    ("queue", "Inspect and manage queued prompts"),
    ("workspace", "Choose an Aiden workspace"),
    ("settings", "Open Telegram agent settings"),
    ("help", "Show Telegram agent help"),
];

/// Build the Bot API command list from [`TELEGRAM_COMMANDS`].
pub fn telegram_bot_commands() -> Vec<TelegramBotCommand> {
    TELEGRAM_COMMANDS
        .iter()
        .map(|(command, description)| TelegramBotCommand {
            command: (*command).to_owned(),
            description: (*description).to_owned(),
        })
        .collect()
}

/// Optional per-model metadata used by [`telegram_model_choice`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelegramProviderModelMeta {
    pub name: Option<String>,
    pub reasoning: bool,
    pub reasoning_override: Option<bool>,
    pub thinking_levels: Option<Vec<String>>,
}

/// Provider descriptor for building [`TelegramModelChoice`]s.
#[derive(Debug, Clone, Default)]
pub struct TelegramProviderInfo {
    pub id: String,
    pub label: String,
    pub model_metadata: BTreeMap<String, TelegramProviderModelMeta>,
}

/// One selectable model entry in the Telegram `/model` menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramModelChoice {
    pub provider_id: String,
    pub provider_label: String,
    pub model: String,
    pub model_label: Option<String>,
    pub reasoning: bool,
    pub thinking_levels: Option<Vec<String>>,
}

/// Construct a [`TelegramModelChoice`] honoring explicit custom reasoning overrides.
pub fn telegram_model_choice(provider: &TelegramProviderInfo, model: &str) -> TelegramModelChoice {
    let meta = provider.model_metadata.get(model);
    let reasoning = meta.and_then(|m| m.reasoning_override.or(Some(m.reasoning))).unwrap_or(false);
    TelegramModelChoice {
        provider_id: provider.id.clone(),
        provider_label: provider.label.clone(),
        model: model.to_owned(),
        model_label: meta.and_then(|m| m.name.clone()),
        reasoning,
        thinking_levels: meta.and_then(|m| m.thinking_levels.clone()),
    }
}

/// Leave out the models the pickers hide (`hiddenModelsByProvider` in settings, legacy lists too).
pub fn visible_telegram_model_choices(
    models: &[TelegramModelChoice],
    hidden_models_by_provider: Option<&aiden_json::Value>,
) -> Vec<TelegramModelChoice> {
    models
        .iter()
        .filter(|choice| !is_model_hidden(hidden_models_by_provider, &choice.provider_id, &choice.model))
        .cloned()
        .collect()
}

/// Extension menu section entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramExtensionSectionButton {
    pub label: String,
    pub callback_data: String,
}

/// Status snapshot rendered by `/status` and `/start`.
#[derive(Debug, Clone, Default)]
pub struct TelegramControlStatus {
    pub bot_username: Option<String>,
    pub allowed_user_id: Option<i64>,
    pub provider_id: Option<String>,
    pub provider_label: Option<String>,
    pub model: Option<String>,
    pub thinking_level: String,
    pub queue_count: usize,
    pub active: bool,
    pub status_label: Option<String>,
    pub durable_bot: bool,
    pub active_submission_id: Option<String>,
    pub workspace_label: String,
    pub last_error: Option<String>,
    pub extension_rows: Vec<String>,
    pub extension_sections: Vec<TelegramExtensionSectionButton>,
}

/// Workspace choice rendered in the `/workspace` menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramWorkspaceChoice {
    pub id: String,
    pub name: String,
    pub folder_path: String,
}

/// Settings options rendered in the `/settings` menu.
#[derive(Debug, Clone, Default)]
pub struct TelegramSettingsMenuOptions {
    pub draft_previews: bool,
    pub activity: Option<TelegramActivityLevel>,
    pub rendering: Option<TelegramRenderingMode>,
    pub voice_mode: Option<TelegramVoiceMode>,
}

/// Rendered menu message + inline keyboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramRenderedMenu {
    pub text: String,
    pub markup: TelegramInlineKeyboardMarkup,
    pub page: usize,
}

fn btn(text: impl Into<String>, callback_data: impl Into<String>) -> TelegramInlineKeyboardButton {
    TelegramInlineKeyboardButton {
        text: text.into(),
        callback_data: Some(callback_data.into()),
        url: None,
        style: None,
    }
}

/// Extract the lowercased command name (stripping any `@botname` suffix).
pub fn command_name(text: &str) -> String {
    let first = trim(text).split(is_js_whitespace).next().unwrap_or("");
    first.to_lowercase().split('@').next().unwrap_or("").to_owned()
}

/// Extract the trimmed argument following the first whitespace in a command message.
pub fn command_argument(text: &str) -> String {
    match text.find(is_js_whitespace) {
        Some(idx) => trim(&text[idx..]).to_owned(),
        None => String::new(),
    }
}

/// Escape `&`, `<`, `>` for Telegram HTML messages.
pub fn escape_html(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn truncate(value: &str, limit: usize) -> String {
    if value.encode_utf16().count() <= limit {
        return value.to_owned();
    }
    format!("{}…", slice_utf16_prefix(value, limit.saturating_sub(1)))
}

/// Every run of whitespace as one space, also at the ends.
fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    for ch in text.chars() {
        let space = is_js_whitespace(ch);
        if !space {
            out.push(ch);
        } else if !in_run {
            out.push(' ');
        }
        in_run = space;
    }
    out
}

/// Build the `/status` HTML summary.
pub fn build_status_text(status: &TelegramControlStatus) -> String {
    let status_label = status.status_label.as_deref().unwrap_or(if status.active { "working" } else { "idle" });
    let queue_summary = if status.durable_bot {
        if status.queue_count > 0 {
            format!(
                "managed in Bot session ({} buffering album{})",
                status.queue_count,
                if status.queue_count == 1 { "" } else { "s" }
            )
        } else {
            "managed in Bot session".to_owned()
        }
    } else {
        status.queue_count.to_string()
    };

    let mut lines = vec![
        "🤖 <b>Aiden Telegram Agent</b>".to_owned(),
        String::new(),
        format!("<b>Bot:</b> @{}", escape_html(status.bot_username.as_deref().unwrap_or("unknown"))),
        format!(
            "<b>Paired owner:</b> <code>{}</code>",
            status.allowed_user_id.map(|id| id.to_string()).unwrap_or_else(|| "none".to_owned())
        ),
        format!("<b>Status:</b> {}", escape_html(status_label)),
    ];

    if status.durable_bot {
        lines.push("<b>Model:</b> managed in Bot settings".to_owned());
    } else {
        let provider = status.provider_label.as_deref().or(status.provider_id.as_deref()).unwrap_or("not configured");
        let model = status.model.as_deref().unwrap_or("—");
        lines.push(format!("<b>Model:</b> <code>{}/{}</code>", escape_html(provider), escape_html(model)));
        lines.push(format!("<b>Thinking:</b> <code>{}</code>", status.thinking_level));
    }

    lines.push(format!("<b>Queue:</b> {}", escape_html(&queue_summary)));
    lines.push(format!("<b>Workspace:</b> {}", escape_html(&status.workspace_label)));
    if let Some(err) = &status.last_error {
        lines.push(format!("<b>Last error:</b> {}", escape_html(err)));
    }
    for row in &status.extension_rows {
        lines.push(escape_html(row));
    }
    lines.join("\n")
}

/// Build the `/start` main inline keyboard menu.
pub fn build_main_menu(status: &TelegramControlStatus) -> TelegramInlineKeyboardMarkup {
    let mut rows: Vec<Vec<TelegramInlineKeyboardButton>> = Vec::new();
    if status.durable_bot {
        let stop_cb = match &status.active_submission_id {
            Some(id) if !id.is_empty() => format!("turn:stop:{id}"),
            _ => "turn:stop".to_owned(),
        };
        rows.push(vec![btn("⏳ Follow-ups", "menu:queue")]);
        rows.push(vec![btn(format!("🗂 Workspace: {}", truncate(&status.workspace_label, 40)), "menu:workspace")]);
        rows.push(vec![btn("🗜 Compact", "compact:ask"), btn("⚙️ Settings", "menu:settings")]);
        if status.active {
            rows.push(vec![btn("🛑 Stop (withdraws follow-ups)", stop_cb)]);
        }
    } else {
        let active = status.provider_label.as_deref().or(status.provider_id.as_deref()).unwrap_or("not configured");
        let model = status.model.as_deref().unwrap_or("—");
        rows.push(vec![btn(format!("🤖 Model: {}", truncate(&format!("{active}/{model}"), 42)), "menu:model")]);
        rows.push(vec![btn(format!("🧠 Thinking: {}", status.thinking_level), "menu:thinking")]);
        rows.push(vec![btn(
            format!("{} Queue: {}", if status.queue_count > 0 { "⏳" } else { "⌛" }, status.queue_count),
            "menu:queue",
        )]);
        rows.push(vec![btn(format!("🗂 Workspace: {}", truncate(&status.workspace_label, 40)), "menu:workspace")]);
        rows.push(vec![btn("🗜 Compact", "compact:ask"), btn("⚙️ Settings", "menu:settings")]);
        if status.active {
            rows.push(vec![btn("⏭ Next", "turn:next"), btn("⏹ Abort", "turn:abort"), btn("🛑 Stop all", "turn:stop")]);
        }
    }
    for section in &status.extension_sections {
        rows.push(vec![btn(&section.label, &section.callback_data)]);
    }
    TelegramInlineKeyboardMarkup { inline_keyboard: rows }
}

/// Build the paginated `/model` selection menu.
pub fn build_model_menu(
    models: &[TelegramModelChoice],
    active_provider_id: Option<&str>,
    active_model: Option<&str>,
    page: usize,
    page_size: usize,
) -> TelegramRenderedMenu {
    let page_size = page_size.max(1);
    let total_pages = models.len().div_ceil(page_size).max(1);
    let safe_page = page.min(total_pages - 1);
    let start = safe_page * page_size;
    let end = (start + page_size).min(models.len());

    let mut rows = vec![vec![btn("⬆️ Main menu", "menu:back")]];
    if total_pages > 1 {
        rows.push(vec![
            btn("⬅️", format!("model:page:{}", safe_page.saturating_sub(1))),
            btn(format!("{}/{}", safe_page + 1, total_pages), "noop"),
            btn("➡️", format!("model:page:{}", (safe_page + 1).min(total_pages - 1))),
        ]);
    }
    for (offset, choice) in models[start..end].iter().enumerate() {
        let selected =
            active_provider_id == Some(choice.provider_id.as_str()) && active_model == Some(choice.model.as_str());
        let label = choice.model_label.as_deref().unwrap_or(&choice.model);
        rows.push(vec![btn(
            format!(
                "{} {}",
                if selected { "🟢" } else { "⚫" },
                truncate(&format!("{}/{label}", choice.provider_label), 48)
            ),
            format!("model:set:{}", start + offset),
        )]);
    }

    let body = if models.is_empty() {
        "No configured models are available. Add a provider in Aiden Settings."
    } else {
        "The selected model is used for future Telegram turns."
    };
    TelegramRenderedMenu {
        text: format!("<b>🤖 Choose a model</b>\n\n{body}"),
        markup: TelegramInlineKeyboardMarkup { inline_keyboard: rows },
        page: safe_page,
    }
}

/// Build the `/thinking` level selection menu.
pub fn build_thinking_menu(current: &str, supported: &[&str]) -> TelegramRenderedMenu {
    let levels: Vec<&str> = if supported.is_empty() { vec!["off"] } else { supported.to_vec() };
    let mut rows = vec![vec![btn("⬆️ Main menu", "menu:back")]];
    for level in levels {
        rows.push(vec![btn(
            format!("{} {level}", if level == current { "🟢" } else { "⚫" }),
            format!("thinking:set:{level}"),
        )]);
    }
    TelegramRenderedMenu {
        text: "<b>🧠 Choose thinking level</b>\n\nApplies to future Telegram turns.".to_owned(),
        markup: TelegramInlineKeyboardMarkup { inline_keyboard: rows },
        page: 0,
    }
}

/// Build the `/queue` guidance menu for a durable Bot session.
pub fn build_durable_bot_queue_menu(pending_albums: usize) -> TelegramRenderedMenu {
    let mut lines = vec![
        "<b>⏳ Bot follow-ups</b>".to_owned(),
        String::new(),
        "Follow-ups sent with <code>/queue &lt;prompt&gt;</code> or <code>/continue</code> enter this Bot's durable session.".to_owned(),
    ];
    if pending_albums > 0 {
        lines.push(String::new());
        lines.push(format!(
            "{pending_albums} media album{} currently buffering before admission.",
            if pending_albums == 1 { " is" } else { "s are" }
        ));
    }
    lines.push(String::new());
    lines.push("Per-item queue inspection, priority reordering, and clearing only queued items are unavailable from Telegram. Manage individual queued messages in Aiden, or use <code>/stop</code> to stop the active reply and withdraw queued follow-ups.".to_owned());
    TelegramRenderedMenu {
        text: lines.join("\n"),
        markup: TelegramInlineKeyboardMarkup {
            inline_keyboard: vec![vec![btn("⬆️ Main menu", "menu:back")], vec![btn("🌀 Refresh", "menu:queue")]],
        },
        page: 0,
    }
}

/// Build the `/queue` menu for a non-durable Telegram queue.
pub fn build_queue_menu(items: &[QueuedTelegramTurn]) -> TelegramRenderedMenu {
    let mut rows = vec![vec![btn("⬆️ Main menu", "menu:back")], vec![btn("🌀 Refresh", "menu:queue")]];
    for (index, item) in items.iter().enumerate() {
        let collapsed = collapse_whitespace(&item.text);
        let prefix = if item.lane == QueueLane::Priority { "⚡ " } else { "" };
        rows.push(vec![btn(
            format!("{}. {prefix}{}", index + 1, truncate(&collapsed, 42)),
            format!("queue:item:{}", item.id.unwrap_or(0)),
        )]);
    }
    if !items.is_empty() {
        rows.push(vec![btn("🧹 Clear queue", "queue:clear:ask")]);
    }
    let text = if items.is_empty() {
        "<b>⌛ Queue is empty</b>".to_owned()
    } else {
        format!("<b>⏳ Queue</b>\n\n{} prompt{} waiting.", items.len(), if items.len() == 1 { "" } else { "s" })
    };
    TelegramRenderedMenu { text, markup: TelegramInlineKeyboardMarkup { inline_keyboard: rows }, page: 0 }
}

/// Build the detail menu for a single queued prompt.
pub fn build_queue_item_menu(item: &QueuedTelegramTurn) -> TelegramRenderedMenu {
    let id = item.id.unwrap_or(0);
    TelegramRenderedMenu {
        text: format!("<b>Queued prompt</b>\n\n<pre>{}</pre>", escape_html(&truncate(&item.text, 3500))),
        markup: TelegramInlineKeyboardMarkup {
            inline_keyboard: vec![
                vec![btn("⬆️ Back", "menu:queue")],
                vec![
                    btn(
                        if item.lane == QueueLane::Priority { "🟡 Priority" } else { "⚡ Make priority" },
                        format!("queue:priority:{id}"),
                    ),
                    btn("🗑 Delete", format!("queue:delete:{id}")),
                ],
            ],
        },
        page: 0,
    }
}

/// Build a generic confirmation menu.
pub fn confirmation_menu(title: &str, confirm_data: &str) -> TelegramRenderedMenu {
    TelegramRenderedMenu {
        text: format!("<b>{}</b>", escape_html(title)),
        markup: TelegramInlineKeyboardMarkup {
            inline_keyboard: vec![vec![btn("✅ Confirm", confirm_data), btn("❌ Cancel", "menu:back")]],
        },
        page: 0,
    }
}

/// Build the `/settings` inline keyboard menu.
pub fn build_settings_menu(options: &TelegramSettingsMenuOptions) -> TelegramRenderedMenu {
    let activity = match options.activity.unwrap_or(TelegramActivityLevel::Quiet) {
        TelegramActivityLevel::Quiet => "quiet",
        TelegramActivityLevel::Thinking => "thinking",
        TelegramActivityLevel::Tools => "tools",
        TelegramActivityLevel::Verbose => "verbose",
    };
    let rendering = match options.rendering.unwrap_or(TelegramRenderingMode::Rich) {
        TelegramRenderingMode::Rich => "rich",
        TelegramRenderingMode::Html => "html",
    };
    let voice = match options.voice_mode.unwrap_or(TelegramVoiceMode::Hidden) {
        TelegramVoiceMode::Hidden => "hidden",
        TelegramVoiceMode::Mirror => "mirror",
        TelegramVoiceMode::Always => "always",
    };
    TelegramRenderedMenu {
        text: [
            "<b>⚙️ Telegram agent settings</b>",
            "",
            "Runtime ownership, credentials, and high-risk permissions remain controlled by Aiden Settings.",
        ]
        .join("\n"),
        markup: TelegramInlineKeyboardMarkup {
            inline_keyboard: vec![
                vec![btn("⬆️ Main menu", "menu:back")],
                vec![btn("🤖 Model", "menu:model")],
                vec![btn("🧠 Thinking", "menu:thinking")],
                vec![btn("🗂 Workspace", "menu:workspace")],
                vec![btn(
                    format!("{} Draft previews", if options.draft_previews { "🟢" } else { "⚫" }),
                    "settings:drafts:toggle",
                )],
                vec![btn(format!("🔧 Activity: {activity}"), "settings:activity:next")],
                vec![btn(format!("📝 Rendering: {rendering}"), "settings:rendering:toggle")],
                vec![btn(format!("👄 Voice: {voice}"), "settings:voice:next")],
            ],
        },
        page: 0,
    }
}

/// Build the `/workspace` selection menu.
pub fn build_workspace_menu(
    workspaces: &[TelegramWorkspaceChoice],
    selected_workspace_id: Option<&str>,
) -> TelegramRenderedMenu {
    let selected = selected_workspace_id.and_then(|id| workspaces.iter().find(|w| w.id == id));
    let current_label = selected.map(|w| w.name.as_str()).unwrap_or(if selected_workspace_id.is_some() {
        "Unavailable"
    } else {
        "Assistant only"
    });
    let mut lines = vec![
        "<b>🗂 Choose a workspace</b>".to_owned(),
        String::new(),
        format!("Current: {}", escape_html(current_label)),
        String::new(),
    ];
    for (idx, w) in workspaces.iter().enumerate() {
        lines.push(format!("{}. {}\n   <code>{}</code>", idx + 1, escape_html(&w.name), escape_html(&w.folder_path)));
    }
    if !workspaces.is_empty() {
        lines.push(String::new());
        lines.push("You can also use <code>/workspace &lt;number&gt;</code>.".to_owned());
    }
    lines.push("Workspace authority is captured when each prompt enters the queue.".to_owned());

    let mut rows = vec![
        vec![btn("⬆️ Main menu", "menu:back")],
        vec![btn(
            format!("{} Assistant only", if selected_workspace_id.is_none() { "🟢" } else { "⚫" }),
            "workspace:set:off",
        )],
    ];
    for (idx, w) in workspaces.iter().enumerate() {
        rows.push(vec![btn(
            format!(
                "{} {}",
                if selected_workspace_id == Some(w.id.as_str()) { "🟢" } else { "⚫" },
                truncate(&w.name, 44)
            ),
            format!("workspace:set:{idx}"),
        )]);
    }
    TelegramRenderedMenu {
        text: lines.join("\n"),
        markup: TelegramInlineKeyboardMarkup { inline_keyboard: rows },
        page: 0,
    }
}
