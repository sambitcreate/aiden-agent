//! Bot issues domain: `renderer/shared/bot-issues.ts`,
//! `main/services/bot-issues/store.ts`, and `main/services/bot-issues/service.ts`.

pub mod service;
pub mod store;

pub use service::{
    BOT_ISSUE_REMIND_AFTER_MS, BotAccessRequestStaleError, BotFolderGrantReplayStaleError, BotIssueActResult,
    BotIssueDeliveryFunnel, BotIssueDeliveryInput, BotIssueRaise, BotIssueResumeResult, BotIssueService,
    BotIssueServiceActions, BotIssueServiceDeps, bot_issue_reminder_title, resolve_deleted_routine_issues,
};
pub use store::{
    BOT_ISSUE_ENTRY_KIND, BOT_ISSUE_LIMIT_BODY_CHARS, BOT_ISSUE_LIMIT_OPEN_PER_BOT, BOT_ISSUE_LIMIT_RETAINED_RESOLVED,
    BOT_ISSUE_LIMIT_TITLE_CHARS, BOT_ISSUE_STATUS_ENTRY_KIND, BOT_ISSUES_FILE, BotAccessAuthorization,
    BotAccessIdentity, BotIssue, BotIssueAccess, BotIssueAction, BotIssueKind, BotIssueResolution,
    BotIssueStatusEntryData, BotIssueStore, StoredBotIssue, bot_directory_name, bot_id_from_directory_name,
    bot_issue_of, bot_issue_status_of, bot_session_directory,
};
