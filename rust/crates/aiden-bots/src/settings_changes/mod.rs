//! Bot self-settings changes (`main/services/bot-settings-changes/{ports,service,tool}.ts` and
//! `renderer/shared/bot-settings-changes.ts`).

pub mod computer;
pub mod model;
pub mod ports;
pub mod service;
pub mod tool;

pub use computer::{
    BotSettingsComputer, BotSettingsComputers, CreatedBotComputer, bot_settings_computer_line,
    parse_bot_settings_computer,
};
pub use model::*;
pub use ports::{BotSettingsPortDeps, BotSettingsPorts, BotSettingsSchedules, create_bot_settings_ports};
pub use service::{
    AppendSettingsEntry, BOT_SETTINGS_CHANGES_FILE, BotSettingsChangeContext, BotSettingsChangeError,
    BotSettingsChangeService, BotSettingsChangeServiceOptions, BotSettingsModelOption, BotSettingsRespondResult,
    create_bot_settings_change_service,
};
pub use tool::{
    UpdateBotTool, UpdateBotToolCall, UpdateBotToolDeps, UpdateBotToolEntry, update_bot_owner_started,
    update_bot_read_outside, update_bot_tool_declaration,
};
