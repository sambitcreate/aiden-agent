//! Keeps the open Bot chat level with what the live feed does not carry: waiting approvals, the
//! provider's usage limit, the Bot's spending, its waiting wake-ups, dictation and shared images.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use aiden_approvals::approval_mode::{ApprovalMode, parse_approval_model};
use aiden_bots::types::{
    BotChatActivityLevel as SavedLevel, BotChatActivityWording as SavedWording, resolve_bot_chat_activity,
};
use aiden_feature_bots_pages::approvals::{BotApprovalAlways, BotApprovalPrompt};
use aiden_feature_bots_pages::chat_pane::{
    BotActivityWording, BotResumeAttempt, BotResumeJournalStore, BotSpendingStatus, BotUsageLimitWait,
    BotVoiceInputState, SharedResumeJournalStore,
};
use aiden_feature_bots_pages::transcript_rows::BotChatActivityLevel;
use aiden_feature_bots_pages::turns::BotTranscriptEntry;
use aiden_generation_core::contracts::{SpendingStatusView, UsageOwner};
use aiden_limits::spending::spending_state_name;
use aiden_limits::spending_core::ScopeKind;
use aiden_limits::usage_limits::format_usage_limit_time;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use super::routine_events::host_for_profile;
use super::ui::{DesktopBotsRoute, parse_bots_route};
use crate::app::App;

/// How often details read from disk are read again while a chat is open.
const DETAILS_EVERY_MS: i64 = 2_000;
/// How often a chat with a notice about to leave, or a Bot at work, is drawn again.
const CLOCK_TICK: Duration = Duration::from_millis(1_000);

/// The Bot whose chat is on screen.
pub(crate) fn open_chat(app: &App) -> Option<String> {
    match parse_bots_route(&app.route().path()) {
        Some(DesktopBotsRoute::Bot { bot_id }) if app.bots_ui.chat_pane.bot_id == bot_id => Some(bot_id),
        _ => None,
    }
}

/// Brings the open chat level. `fresh` reads the saved details again at once. Returns whether the
/// chat changed.
pub(super) fn sync(app: &mut App, tx: &mut rune::Tx, fresh: bool) -> bool {
    let Some(bot_id) = open_chat(app) else {
        // Nobody is looking at a chat: its cards are read again when one opens.
        app.bots_ui.chat_details_read = None;
        if app.bots_ui.chat_pane.visit_active && !app.bots_ui.chat_pane.bot_id.is_empty() {
            app.bots_ui.chat_pane.on_leave();
        }
        return app.bots_ui.chat_pane.approvals.set_bot_id(None).is_some();
    };
    let now = app.now();
    let mut changed = sync_clock(app, tx, now);
    changed |= sync_approvals(app, &bot_id);
    changed |= sync_usage_limit(app, &bot_id, now);
    changed |= sync_images(app);
    let due = match &app.bots_ui.chat_details_read {
        Some((read, at)) => *read != bot_id || now - at >= DETAILS_EVERY_MS || now < *at,
        None => true,
    };
    if fresh || due || app.bots_ui.chat_pane.spending_refetch_due() {
        app.bots_ui.chat_details_read = Some((bot_id.clone(), now));
        changed |= sync_details(app, &bot_id);
    }
    changed
}

/// The window gained or lost focus: a cost question asked in an earlier visit never carries over.
pub(crate) fn window_focus(app: &mut App, focused: bool) {
    if open_chat(app).is_none() {
        return;
    }
    if focused {
        app.bots_ui.chat_pane.on_window_focus();
    } else {
        app.bots_ui.chat_pane.on_window_blur();
    }
}

fn sync_clock(app: &mut App, tx: &mut rune::Tx, now: i64) -> bool {
    let pane = &mut app.bots_ui.chat_pane;
    let before = (pane.toasts.len(), pane.approval_status.is_some(), pane.avatar_pose, pane.pending_sends.len());
    let earlier = pane.now_ms;
    pane.tick(now);
    let after = (pane.toasts.len(), pane.approval_status.is_some(), pane.avatar_pose, pane.pending_sends.len());
    // The status line counts seconds while the Bot works.
    let working = pane.is_running() || pane.usage_limit.is_some();
    if working || after.0 > 0 || after.1 || pane.avatar_moment_at.is_some() || !pane.accepted_at.is_empty() {
        tx.wake_after(CLOCK_TICK);
    }
    before != after || (working && earlier / 1_000 != now / 1_000)
}

fn sync_approvals(app: &mut App, bot_id: &str) -> bool {
    let waiting: Vec<BotApprovalPrompt> =
        app.services.bots.runtime.approvals.pending(Some(bot_id)).into_iter().map(pane_prompt).collect();
    let pane = &mut app.bots_ui.chat_pane;
    pane.approvals.set_bot_id(Some(bot_id.to_owned()));
    if pane.approvals.prompts() == waiting.as_slice() {
        return false;
    }
    let gone: Vec<String> = pane
        .approvals
        .prompts()
        .iter()
        .filter(|shown| !waiting.iter().any(|prompt| prompt.wait_id == shown.wait_id))
        .map(|shown| shown.wait_id.clone())
        .collect();
    let mut changed = !gone.is_empty();
    for wait_id in gone {
        pane.on_approval_settled(&wait_id);
    }
    for prompt in waiting {
        if !pane.approvals.prompts().contains(&prompt) {
            pane.on_approval_prompt(prompt);
            changed = true;
        }
    }
    changed
}

fn pane_prompt(prompt: aiden_bot_runtime::bot_approvals::BotApprovalPrompt) -> BotApprovalPrompt {
    BotApprovalPrompt {
        bot_id: prompt.bot_id,
        wait_id: prompt.wait_id,
        tool_call_id: prompt.tool_call_id,
        tool_name: prompt.tool_name,
        summary: prompt.summary,
        arguments_hash: prompt.arguments_hash,
        run_hash: prompt.run_hash,
        always: prompt.always.map(|always| BotApprovalAlways {
            key: always.key,
            count: usize::try_from(always.count).unwrap_or_default(),
        }),
        auto_would_judge: prompt.auto_would_judge,
    }
}

fn sync_usage_limit(app: &mut App, bot_id: &str, now: i64) -> bool {
    let owner = UsageOwner::Bot(bot_id.to_owned());
    let wait = app.services.limits.gate.waits().into_iter().find(|wait| wait.owner == owner).map(|wait| {
        let next_try_at = wait.next_try_at as i64;
        BotUsageLimitWait {
            provider_label: wait.provider_label,
            next_try_at,
            trying: wait.trying,
            next_try: format_usage_limit_time(next_try_at, now, &local_offset_ms),
        }
    });
    if app.bots_ui.chat_pane.usage_limit == wait {
        return false;
    }
    app.bots_ui.chat_pane.usage_limit = wait;
    true
}

/// This computer's local time minus UTC at `utc_ms`.
fn local_offset_ms(utc_ms: i64) -> i64 {
    let zone = aiden_schedule::tz::system_timezone();
    aiden_schedule::tz::utc_offset_secs(&zone, utc_ms.div_euclid(1_000)).map_or(0, |secs| i64::from(secs) * 1_000)
}

/// Decodes the images the Bot shared, once each.
fn sync_images(app: &mut App) -> bool {
    let new: Vec<(String, Vec<u8>)> = app
        .bots_ui
        .chat_pane
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            BotTranscriptEntry::SharedImage { id, data, .. }
                if !data.is_empty() && !app.bots_ui.chat_pane.shared_images.contains_key(id) =>
            {
                let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
                Some((id.clone(), bytes))
            }
            _ => None,
        })
        .collect();
    let changed = !new.is_empty();
    for (id, bytes) in new {
        let image = app.shell_cores.image_cache.load(bytes);
        app.bots_ui.chat_pane.set_shared_image(id, image);
    }
    changed
}

fn sync_details(app: &mut App, bot_id: &str) -> bool {
    let settings = app.services.settings.get_raw().unwrap_or_default();
    let has_judge = settings.get("approvalModel").is_some_and(|model| parse_approval_model(model).is_some());
    let mode = match crate::remote_workspaces::desktop_approval_mode(&app.services.stores) {
        ApprovalMode::Auto => "auto",
        ApprovalMode::Ask => "ask",
        ApprovalMode::Never => "never",
    };
    let bots = app.services.bots.list_bots().unwrap_or_default();
    let activity = |bot: &aiden_bots::types::BotDefinition| resolve_bot_chat_activity(bot.chat_activity);
    let stored = bots.iter().find(|bot| bot.id == bot_id).map(activity).unwrap_or_default();
    let level = match stored.level {
        SavedLevel::Quiet => BotChatActivityLevel::Quiet,
        SavedLevel::Summary => BotChatActivityLevel::Summary,
        SavedLevel::Detailed => BotChatActivityLevel::Detailed,
    };
    let wording = match stored.wording {
        SavedWording::Follows => BotActivityWording::Follows,
        SavedWording::Thinking => BotActivityWording::Thinking,
    };
    let others = bots.iter().any(|bot| bot.id != bot_id && activity(bot).level == SavedLevel::Detailed);
    let wake_ups: HashSet<String> = host_for_profile(&app.services.bots.runtime.profile_dir)
        .map(|host| host.wake_ups().pending(bot_id).into_iter().map(|wake_up| wake_up.id).collect())
        .unwrap_or_default();
    let show = app.appearance.show_tool_activity;
    // Spending that can't be read keeps what was last shown.
    let spending = app.services.limits.spending.status(ScopeKind::Bot, bot_id).ok();

    let pane = &mut app.bots_ui.chat_pane;
    let seen = (
        pane.has_judge_model,
        pane.approval_mode.clone(),
        pane.stored_chat_activity_level,
        pane.wording,
        pane.other_bot_detailed,
        pane.show_tool_activity_setting,
    );
    let next = (has_judge, mode.to_owned(), level, wording, others, show);
    let mut changed = seen != next || pane.waiting_wake_ups != wake_ups;
    (
        pane.has_judge_model,
        pane.approval_mode,
        pane.stored_chat_activity_level,
        pane.wording,
        pane.other_bot_detailed,
        pane.show_tool_activity_setting,
    ) = next;
    pane.waiting_wake_ups = wake_ups;
    if let Some(spending) = spending {
        let spending = spending.as_ref().map(pane_spending);
        if pane.spending != spending {
            pane.on_spending_status(spending);
            changed = true;
        }
    }
    changed
}

fn pane_spending(view: &SpendingStatusView) -> BotSpendingStatus {
    let (kind, id) = aiden_limits::spending::owner_parts(&view.owner);
    BotSpendingStatus {
        owner_kind: kind.to_owned(),
        owner_id: id.to_owned(),
        period: view.period.clone(),
        limit_usd: view.limit_usd,
        extra_usd: view.extra_usd,
        spent_usd: view.spent_usd,
        state: spending_state_name(view.state).to_owned(),
        period_start: view.period_start.map(|at| at as i64),
        period_end: view.period_end.map(|at| at as i64),
    }
}

/// Raises the limit the person was looking at. A limit that moved since shows its new state
/// instead.
pub(super) fn allow_more_spending(app: &mut App, bot_id: &str) {
    let Some(shown) = app.bots_ui.chat_pane.spending.clone() else {
        app.bots_ui.chat_pane.allow_more_in_flight = false;
        return;
    };
    let answer = app.services.limits.spending.allow_more_if(ScopeKind::Bot, bot_id, |current| {
        let current = pane_spending(current);
        current.period == shown.period
            && current.period_start == shown.period_start
            && current.limit_usd == shown.limit_usd
            && current.extra_usd == shown.extra_usd
    });
    let pane = &mut app.bots_ui.chat_pane;
    pane.allow_more_in_flight = false;
    match answer {
        Ok((view, _)) => pane.on_spending_status(view.as_ref().map(pane_spending)),
        Err(_) => app.toast_error_now("The limit could not be raised. Please try again.", None),
    }
}

/// The Bot chat on screen, as [`crate::bots::ui::BotsUi::voice_bot`] names it: a Bot of this
/// computer by its id, a paired computer's by both ids.
fn listening_chat(app: &App) -> Option<String> {
    match super::composer_sync::open_box(app)? {
        DesktopBotsRoute::Bot { bot_id } => Some(bot_id),
        DesktopBotsRoute::RemoteBot { host_id, bot_id } => Some(paired_voice_bot(&host_id, &bot_id)),
        DesktopBotsRoute::Home | DesktopBotsRoute::Create => None,
    }
}

pub(super) fn paired_voice_bot(host_id: &str, bot_id: &str) -> String {
    format!("{host_id}/{bot_id}")
}

/// What the open chat's microphone shows.
fn shown_voice(app: &mut App) -> Option<&mut BotVoiceInputState> {
    match super::composer_sync::open_box(app)? {
        DesktopBotsRoute::Bot { .. } => Some(&mut app.bots_ui.chat_pane.voice_state),
        DesktopBotsRoute::RemoteBot { .. } => {
            app.bots_ui.remote_bot.as_mut().map(|active| &mut active.state.voice_state)
        }
        DesktopBotsRoute::Home | DesktopBotsRoute::Create => None,
    }
}

/// Starts dictation into the open Bot's composer, named as [`listening_chat`] names it.
pub(super) fn start_voice(app: &mut App, chat: &str) {
    if app.bots_ui.voice_bot.is_some() || app.composer_dictation.is_textbox_readonly() {
        if let Some(shown) = shown_voice(app) {
            *shown = BotVoiceInputState::Idle;
        }
        return;
    }
    app.bots_ui.voice_bot = Some(chat.to_owned());
    crate::dictation::toggle_composer(app);
    sync_voice(app);
}

pub(super) fn stop_voice(app: &mut App) {
    if app.bots_ui.voice_bot.is_some() && app.dictation.composer_recording() {
        crate::dictation::toggle_composer(app);
    }
    sync_voice(app);
}

/// Shows where dictation into a Bot's composer stands, and ends it when that chat is left.
pub(crate) fn sync_voice(app: &mut App) -> bool {
    let Some(chat) = app.bots_ui.voice_bot.clone() else { return false };
    let open = listening_chat(app).as_deref() == Some(chat.as_str());
    if !open && app.dictation.composer_recording() {
        // The microphone never stays open behind a chat nobody is looking at.
        crate::dictation::toggle_composer(app);
    }
    let state = if app.dictation.composer_recording() {
        BotVoiceInputState::Recording
    } else if app.dictation.composer_transcribing() || app.composer_dictation.is_textbox_readonly() {
        BotVoiceInputState::Transcribing
    } else {
        app.bots_ui.voice_bot = None;
        BotVoiceInputState::Idle
    };
    match shown_voice(app) {
        Some(shown) if open && *shown != state => {
            *shown = state;
            true
        }
        _ => false,
    }
}

/// The words dictation has heard for the open Bot's composer, which may still change.
pub(super) fn heard(app: &App) -> &str {
    let ours = app.bots_ui.voice_bot.is_some() && listening_chat(app) == app.bots_ui.voice_bot;
    if ours { &app.composer_dictation.live_preview } else { "" }
}

/// Puts dictated words in the composer of the Bot they were spoken to. Returns whether a Bot's
/// composer was listening; words for a chat the person has left are dropped.
pub(crate) fn take_transcript(app: &mut App, words: &str) -> bool {
    let Some(chat) = app.bots_ui.voice_bot.clone() else { return false };
    if listening_chat(app).as_deref() != Some(chat.as_str()) {
        return true;
    }
    match super::composer_sync::open_box(app) {
        Some(DesktopBotsRoute::RemoteBot { .. }) => {
            if let Some(active) = &mut app.bots_ui.remote_bot {
                active.state.on_voice_transcript(words);
                active.state.sync_edits(&mut active.edits);
            }
            super::ui::save_remote_draft(app);
        }
        _ => {
            app.bots_ui.chat_pane.on_voice_transcript(words);
            app.bots_ui.chat_edits.composer.replace_text(app.bots_ui.chat_pane.draft.as_str());
        }
    }
    true
}

/// Resume requests waiting for an answer, kept in the profile so a restart can still confirm them.
#[derive(Debug)]
struct ResumeJournalFile {
    path: PathBuf,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ResumeJournalDocument {
    version: u32,
    attempts: Vec<BotResumeAttempt>,
}

const JOURNAL_UNREADABLE: &str = "Saved Resume requests need review.";

pub(super) fn resume_journal_at(path: &Path) -> SharedResumeJournalStore {
    Rc::new(RefCell::new(ResumeJournalFile { path: path.to_owned() }))
}

impl ResumeJournalFile {
    fn read(&self) -> Result<ResumeJournalDocument, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ResumeJournalDocument { version: 1, attempts: Vec::new() });
            }
            Err(_) => return Err(JOURNAL_UNREADABLE.to_owned()),
        };
        // A journal this build can't read may hold a Resume already sent, so it is never replaced.
        serde_json::from_str::<ResumeJournalDocument>(&text)
            .ok()
            .filter(|document| document.version == 1)
            .ok_or_else(|| JOURNAL_UNREADABLE.to_owned())
    }

    fn write(&self, document: &ResumeJournalDocument) -> Result<(), String> {
        let text = serde_json::to_string(document).map_err(|error| error.to_string())?;
        let value = aiden_json::parse(&text).map_err(|error| error.to_string())?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let options =
            aiden_fs::WriteJson { space: Some(2), trailing_newline: true, write: aiden_fs::WriteAtomic::default() };
        aiden_fs::write_json_atomic(&self.path, &value, options).map_err(|error| error.to_string())
    }
}

impl BotResumeJournalStore for ResumeJournalFile {
    fn load(&self, bot_id: &str) -> Result<Vec<BotResumeAttempt>, String> {
        Ok(self.read()?.attempts.into_iter().filter(|attempt| attempt.bot_id == bot_id).collect())
    }

    fn save(&mut self, attempt: &BotResumeAttempt) -> Result<(), String> {
        let mut document = self.read()?;
        document.attempts.retain(|saved| saved.request_id != attempt.request_id);
        document.attempts.push(attempt.clone());
        self.write(&document)
    }

    fn remove(&mut self, bot_id: &str, request_id: &str) -> Result<(), String> {
        let mut document = self.read()?;
        document.attempts.retain(|saved| saved.bot_id != bot_id || saved.request_id != request_id);
        self.write(&document)
    }
}
