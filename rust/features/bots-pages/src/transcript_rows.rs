//! Bot transcript rows projection (`renderer/main/bots/bot-transcript-rows.ts`).

use std::collections::HashMap;

use aiden_shared::mcp_apps::McpBotAppCall;
use serde::{Deserialize, Serialize};

use crate::activity_steps::{BotRecapStep, BotRecapStepStatus, BotToolPhase, bot_recap_issues, bot_settle_steps};
use crate::turns::{
    BotFileOperation, BotHandoffKind, BotHandoffOutcome, BotLeftOutConnector, BotNoticeKind, BotPeerDirection,
    BotPeerMessageKind, BotRoutineReportEntry, BotSkippedRoutineEntry, BotTranscriptEntry, BotTurn, BotTurnVisitor,
    bot_handoff_result_line, bot_message_row_label, bot_message_status_line, walk_bot_turns,
};

/// Chat activity visibility level (`BotChatActivityLevel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotChatActivityLevel {
    #[default]
    Quiet,
    Summary,
    Detailed,
}

/// Queue mode for a message waiting on a running Bot turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BotQueuedMode {
    Steer,
    FollowUp,
}

/// A message waiting on a running Bot turn (`BotQueuedMessage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotQueuedMessage {
    pub submission_id: String,
    pub mode: BotQueuedMode,
    pub text: String,
    #[serde(default)]
    pub image_count: usize,
}

/// Options for [`bot_transcript_rows`] (`BotTranscriptRowOptions`).
#[derive(Debug, Clone, Default)]
pub struct BotTranscriptRowOptions {
    pub running: bool,
    pub level: BotChatActivityLevel,
    pub queued: Vec<BotQueuedMessage>,
}

/// One row rendered in a Bot chat transcript (`BotTranscriptRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotTranscriptRow {
    BotMessage {
        id: String,
        label: String,
        bot_name: String,
        text: String,
    },
    BotMessageStatus {
        id: String,
        label: String,
        text: Option<String>,
    },
    User {
        id: String,
        text: String,
    },
    HandoffResult {
        id: String,
        outcome: BotHandoffOutcome,
        signed_in: bool,
        text: String,
        note: Option<String>,
    },
    Routine {
        id: String,
        label: String,
        text: String,
    },
    Peer {
        id: String,
        exchange_id: String,
        direction: BotPeerDirection,
        peer_name: String,
        message_kind: BotPeerMessageKind,
    },
    Assistant {
        id: String,
        text: String,
        streaming: bool,
    },
    Recap {
        id: String,
        steps: Vec<BotRecapStep>,
        duration_ms: u64,
        live: bool,
    },
    /// The connector apps a turn's finished calls may have shown, under its steps, whatever the
    /// activity level.
    McpApps {
        id: String,
        calls: Vec<McpBotAppCall>,
    },
    Stopped {
        id: String,
    },
    Queued {
        id: String,
        submission_id: String,
        text: String,
    },
    File {
        id: String,
        path: String,
        operation: BotFileOperation,
    },
    Image {
        id: String,
        name: String,
        mime_type: String,
        size: usize,
        data: String,
    },
    Notice {
        id: String,
        notice: BotNoticeKind,
    },
    Connect {
        id: String,
        card: serde_json::Value,
    },
    Failed {
        id: String,
        retry_text: Option<String>,
        error_message: Option<String>,
    },
    MemoryUpdate {
        id: String,
    },
    RoutineProposal {
        id: String,
        proposal: serde_json::Value,
        status: String,
        routine_id: Option<String>,
        superseded_by: Option<String>,
    },
    SettingsChange {
        id: String,
        change: serde_json::Value,
        status: String,
    },
    SkillProposal {
        id: String,
        proposal: serde_json::Value,
        status: String,
    },
    LessonProposal {
        id: String,
        lesson: serde_json::Value,
        status: String,
    },
    LessonLearned {
        id: String,
        lesson: serde_json::Value,
        status: String,
    },
    MemoryTidy {
        id: String,
        change_id: Option<String>,
    },
    WakeUp {
        id: String,
        wake_up_id: String,
        fire_at: i64,
    },
    RoutinesSkipped {
        id: String,
        since: i64,
        routines: Vec<BotSkippedRoutineEntry>,
    },
    ConnectorsLeftOut {
        id: String,
        connectors: Vec<BotLeftOutConnector>,
    },
    RoutineReport {
        id: String,
        report: BotRoutineReportEntry,
    },
}

impl BotTranscriptRow {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::BotMessage { .. } => "bot_message",
            Self::BotMessageStatus { .. } => "bot_message_status",
            Self::User { .. } => "user",
            Self::HandoffResult { .. } => "handoff_result",
            Self::Routine { .. } => "routine",
            Self::Peer { .. } => "peer",
            Self::Assistant { .. } => "assistant",
            Self::Recap { .. } => "recap",
            Self::McpApps { .. } => "mcp_apps",
            Self::Stopped { .. } => "stopped",
            Self::Queued { .. } => "queued",
            Self::File { .. } => "file",
            Self::Image { .. } => "image",
            Self::Notice { .. } => "notice",
            Self::Connect { .. } => "connect",
            Self::Failed { .. } => "failed",
            Self::MemoryUpdate { .. } => "memory_update",
            Self::RoutineProposal { .. } => "routine_proposal",
            Self::SettingsChange { .. } => "settings_change",
            Self::SkillProposal { .. } => "skill_proposal",
            Self::LessonProposal { .. } => "lesson_proposal",
            Self::LessonLearned { .. } => "lesson_learned",
            Self::MemoryTidy { .. } => "memory_tidy",
            Self::WakeUp { .. } => "wake_up",
            Self::RoutinesSkipped { .. } => "routines_skipped",
            Self::ConnectorsLeftOut { .. } => "connectors_left_out",
            Self::RoutineReport { .. } => "routine_report",
        }
    }
}

/// Returns the newest failed turn's id if it is the last meaningful entry and has retry text (`botRetryableFailedTurn`).
fn bot_retryable_failed_turn_id(entries: &[BotTranscriptEntry]) -> Option<&str> {
    for entry in entries.iter().rev() {
        match entry {
            BotTranscriptEntry::FailedTurn { id, retry_text, .. } => {
                return retry_text.as_ref().filter(|s| !s.is_empty()).map(|_| id.as_str());
            }
            BotTranscriptEntry::Notice { .. }
            | BotTranscriptEntry::MemoryUpdate { .. }
            | BotTranscriptEntry::RoutineReport { .. }
            | BotTranscriptEntry::Issue { .. } => {
                continue;
            }
            _ => return None,
        }
    }
    None
}

/// Each reply's calls with the window an app for it was taken in: from the reply to the next reply
/// that made the same call id (providers may reuse one), keyed by the reply's entry id
/// (`botCallWindows`).
fn bot_call_windows(entries: &[BotTranscriptEntry]) -> HashMap<&str, Vec<McpBotAppCall>> {
    let mut made: Vec<(&str, McpBotAppCall)> = Vec::new();
    let mut last: HashMap<&str, usize> = HashMap::new();
    for entry in entries {
        let BotTranscriptEntry::Assistant { id: entry_id, tool_calls, at, .. } = entry else { continue };
        let at = at.and_then(|at| u64::try_from(at).ok());
        for call in tool_calls {
            if let (Some(previous), Some(_)) = (last.get(call.id.as_str()).and_then(|i| made.get_mut(*i)), at) {
                previous.1.until = at;
            }
            // Only a connector tool (named `<server>__<tool>`) can show an app.
            if call.name.contains("__") {
                last.insert(&call.id, made.len());
                made.push((entry_id, McpBotAppCall { id: call.id.clone(), since: at, until: None }));
            } else {
                last.remove(call.id.as_str());
            }
        }
    }
    let mut by_entry: HashMap<&str, Vec<McpBotAppCall>> = HashMap::new();
    for (entry_id, call) in made {
        by_entry.entry(entry_id).or_default().push(call);
    }
    by_entry
}

/// Projects durable Bot transcript entries into chat rows (`botTranscriptRows`).
pub fn bot_transcript_rows(
    entries: &[BotTranscriptEntry],
    partial: Option<&str>,
    options: &BotTranscriptRowOptions,
) -> Vec<BotTranscriptRow> {
    struct RowBuilder<'a> {
        rows: Vec<BotTranscriptRow>,
        answer_rows: HashMap<usize, usize>,
        /// Each reply's connector calls, by entry id.
        windows: HashMap<&'a str, Vec<McpBotAppCall>>,
        /// Each turn's connector calls.
        turn_calls: HashMap<usize, Vec<McpBotAppCall>>,
        retryable_id: Option<&'a str>,
        level: BotChatActivityLevel,
    }

    impl BotTurnVisitor for RowBuilder<'_> {
        fn on_end(&mut self, turn: BotTurn, live: bool) {
            let steps: Vec<BotRecapStep> =
                turn.steps.into_iter().filter(|step| step.kind != BotToolPhase::Waiting).collect();
            let settled = if live { steps.clone() } else { bot_settle_steps(&steps, turn.stopped || turn.interrupted) };
            let issues = bot_recap_issues(&settled);
            let needs_saying = !live && (issues.failed > 0 || issues.blocked > 0);
            if !steps.is_empty()
                && (self.level == BotChatActivityLevel::Detailed
                    || (self.level == BotChatActivityLevel::Summary && !live)
                    || needs_saying)
            {
                let start_at = turn.start_at.or(turn.last_at).unwrap_or(0);
                let last_at = turn.last_at.unwrap_or(0);
                let duration_ms = (last_at - start_at).max(0) as u64;
                let recap = BotTranscriptRow::Recap {
                    id: format!("{}:recap", turn.start.id()),
                    steps: settled,
                    duration_ms,
                    live,
                };
                match self.answer_rows.get_mut(&turn.seq) {
                    Some(answer_row) if !live => {
                        self.rows.insert(*answer_row, recap);
                        *answer_row += 1;
                    }
                    _ => self.rows.push(recap),
                }
            }
            // An app shows below the turn's steps (or where they would be), live or not.
            let finished = |id: &str| steps.iter().any(|s| s.id == id && s.status == BotRecapStepStatus::Ok);
            let mut calls = self.turn_calls.remove(&turn.seq).unwrap_or_default();
            calls.retain(|call| finished(&call.id));
            if !calls.is_empty() {
                let apps = BotTranscriptRow::McpApps { id: format!("{}:apps", turn.start.id()), calls };
                match self.answer_rows.get(&turn.seq) {
                    Some(answer_row) if !live => self.rows.insert(*answer_row, apps),
                    _ => self.rows.push(apps),
                }
            }
            if turn.stopped && !live {
                self.rows.push(BotTranscriptRow::Stopped { id: format!("{}:stopped", turn.start.id()) });
            }
        }

        fn on_entry(&mut self, entry: &BotTranscriptEntry, turn: Option<&BotTurn>) {
            if let (BotTranscriptEntry::Assistant { id, .. }, Some(turn)) = (entry, turn)
                && let Some(calls) = self.windows.remove(id.as_str())
            {
                self.turn_calls.entry(turn.seq).or_default().extend(calls);
            }
            match entry {
                BotTranscriptEntry::User { id, text, .. } | BotTranscriptEntry::QuestionAnswer { id, text, .. } => {
                    self.rows.push(BotTranscriptRow::User { id: id.clone(), text: text.clone() });
                }
                BotTranscriptEntry::HandoffResult { id, kind, outcome, action, note, origin, .. } => {
                    self.rows.push(BotTranscriptRow::HandoffResult {
                        id: id.clone(),
                        outcome: *outcome,
                        signed_in: *kind == BotHandoffKind::SignIn && *outcome == BotHandoffOutcome::Done,
                        text: bot_handoff_result_line(*kind, *outcome, action, origin.as_deref()),
                        note: note.as_ref().filter(|s| !s.is_empty()).cloned(),
                    });
                }
                BotTranscriptEntry::BotMessage { id, kind, bot_name, text, .. } => {
                    self.rows.push(BotTranscriptRow::BotMessage {
                        id: id.clone(),
                        label: bot_message_row_label(*kind, bot_name),
                        bot_name: bot_name.clone(),
                        text: text.clone(),
                    });
                }
                BotTranscriptEntry::BotMessageStatus { id, data, .. } => {
                    let text = if data.outcome == crate::turns::BotMessageStatusOutcome::RepliedWhilePaused {
                        data.text.as_ref().filter(|s| !s.is_empty()).cloned()
                    } else {
                        None
                    };
                    self.rows.push(BotTranscriptRow::BotMessageStatus {
                        id: id.clone(),
                        label: bot_message_status_line(data),
                        text,
                    });
                }
                BotTranscriptEntry::Routine { id, label, text, .. } => {
                    self.rows.push(BotTranscriptRow::Routine {
                        id: id.clone(),
                        label: label.clone(),
                        text: text.clone(),
                    });
                }
                BotTranscriptEntry::Peer { id, exchange_id, direction, peer_name, message_kind, .. } => {
                    self.rows.push(BotTranscriptRow::Peer {
                        id: id.clone(),
                        exchange_id: exchange_id.clone(),
                        direction: *direction,
                        peer_name: peer_name.clone(),
                        message_kind: *message_kind,
                    });
                }
                BotTranscriptEntry::Assistant { id, text, tool_calls, .. } => {
                    if !text.trim().is_empty() {
                        if tool_calls.is_empty()
                            && let Some(t) = turn
                        {
                            self.answer_rows.insert(t.seq, self.rows.len());
                        }
                        self.rows.push(BotTranscriptRow::Assistant {
                            id: id.clone(),
                            text: text.clone(),
                            streaming: false,
                        });
                    }
                }
                BotTranscriptEntry::File { id, path, operation, .. } => {
                    self.rows.push(BotTranscriptRow::File {
                        id: id.clone(),
                        path: path.clone(),
                        operation: *operation,
                    });
                }
                BotTranscriptEntry::SharedImage { id, name, mime_type, size, data, .. } => {
                    self.rows.push(BotTranscriptRow::Image {
                        id: id.clone(),
                        name: name.clone(),
                        mime_type: mime_type.clone(),
                        size: *size,
                        data: data.clone(),
                    });
                }
                BotTranscriptEntry::Notice { id, notice, .. } => {
                    self.rows.push(BotTranscriptRow::Notice { id: id.clone(), notice: *notice });
                }
                BotTranscriptEntry::ConnectCard { id, card, .. } => {
                    self.rows.push(BotTranscriptRow::Connect { id: id.clone(), card: card.clone() });
                }
                BotTranscriptEntry::FailedTurn { id, retry_text, error_message, .. } => {
                    self.rows.push(BotTranscriptRow::Failed {
                        id: id.clone(),
                        retry_text: if self.retryable_id == Some(id.as_str()) { retry_text.clone() } else { None },
                        error_message: error_message.as_ref().filter(|s| !s.is_empty()).cloned(),
                    });
                }
                BotTranscriptEntry::MemoryUpdate { id, .. } => {
                    if !matches!(self.rows.last(), Some(BotTranscriptRow::MemoryUpdate { .. })) {
                        self.rows.push(BotTranscriptRow::MemoryUpdate { id: id.clone() });
                    }
                }
                BotTranscriptEntry::RoutineProposal { id, proposal, status, routine_id, superseded_by, .. } => {
                    self.rows.push(BotTranscriptRow::RoutineProposal {
                        id: id.clone(),
                        proposal: proposal.clone(),
                        status: status.clone(),
                        routine_id: routine_id.clone(),
                        superseded_by: superseded_by.clone(),
                    });
                }
                BotTranscriptEntry::LessonProposal { id, lesson, status, .. } => {
                    self.rows.push(BotTranscriptRow::LessonProposal {
                        id: id.clone(),
                        lesson: lesson.clone(),
                        status: status.clone(),
                    });
                }
                BotTranscriptEntry::LessonLearned { id, lesson, status, .. } => {
                    self.rows.push(BotTranscriptRow::LessonLearned {
                        id: id.clone(),
                        lesson: lesson.clone(),
                        status: status.clone(),
                    });
                }
                BotTranscriptEntry::MemoryTidy { id, change_id, .. } => {
                    self.rows.push(BotTranscriptRow::MemoryTidy { id: id.clone(), change_id: change_id.clone() });
                }
                BotTranscriptEntry::WakeUp { id, wake_up_id, fire_at, .. } => {
                    self.rows.push(BotTranscriptRow::WakeUp {
                        id: id.clone(),
                        wake_up_id: wake_up_id.clone(),
                        fire_at: *fire_at,
                    });
                }
                BotTranscriptEntry::SkillProposal { id, proposal, status, .. } => {
                    self.rows.push(BotTranscriptRow::SkillProposal {
                        id: id.clone(),
                        proposal: proposal.clone(),
                        status: status.clone(),
                    });
                }
                BotTranscriptEntry::SettingsChange { id, change, status, .. } => {
                    let mode_applied = change.get("mode").and_then(|v| v.as_str()) == Some("applied");
                    if mode_applied || status == "applied" || status == "edited" {
                        self.rows.push(BotTranscriptRow::SettingsChange {
                            id: id.clone(),
                            change: change.clone(),
                            status: status.clone(),
                        });
                    }
                }
                BotTranscriptEntry::RoutinesSkipped { id, since, routines, .. } => {
                    self.rows.push(BotTranscriptRow::RoutinesSkipped {
                        id: id.clone(),
                        since: *since,
                        routines: routines.clone(),
                    });
                }
                BotTranscriptEntry::ConnectorsLeftOut { id, connectors, .. } => {
                    self.rows
                        .push(BotTranscriptRow::ConnectorsLeftOut { id: id.clone(), connectors: connectors.clone() });
                }
                BotTranscriptEntry::RoutineReport { id, report } => {
                    self.rows.push(BotTranscriptRow::RoutineReport { id: id.clone(), report: report.clone() });
                }
                BotTranscriptEntry::Issue { .. } | BotTranscriptEntry::ToolResult { .. } => {}
            }
        }
    }

    let retryable_id = if options.running { None } else { bot_retryable_failed_turn_id(entries) };
    let mut builder = RowBuilder {
        rows: Vec::new(),
        answer_rows: HashMap::new(),
        windows: bot_call_windows(entries),
        turn_calls: HashMap::new(),
        retryable_id,
        level: options.level,
    };
    walk_bot_turns(entries, options.running, &mut builder);
    let mut rows = builder.rows;

    if let Some(p) = partial
        && !p.trim().is_empty()
    {
        rows.push(BotTranscriptRow::Assistant {
            id: "partial".to_owned(),
            text: p.to_owned(),
            streaming: options.running,
        });
    }

    for message in &options.queued {
        let text = if !message.text.trim().is_empty() {
            message.text.clone()
        } else if message.image_count == 1 {
            "Photo".to_owned()
        } else if message.image_count > 1 {
            format!("{} photos", message.image_count)
        } else {
            String::new()
        };
        if text.is_empty() {
            continue;
        }
        let id = format!("queued:{}", message.submission_id);
        match message.mode {
            BotQueuedMode::Steer => rows.push(BotTranscriptRow::User { id, text }),
            BotQueuedMode::FollowUp => {
                rows.push(BotTranscriptRow::Queued { id, submission_id: message.submission_id.clone(), text });
            }
        }
    }

    rows
}
